// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A repository of our own that foreign objects pass through first. Of a
//! foreign `.git` only object files and the text of refs are read.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use git2::{Oid, Repository};

use super::place::{unreadable, unreadable_at, Budget, Dir, Kind};
use super::tree::RULES;
use super::{git, Stop};

/// The largest object taken, and the largest file of a working tree.
pub(super) const OBJECT: u64 = 512 << 20;
const PACK: u64 = 8 << 30;
const PACK_OBJECTS: usize = 20_000_000;
const REF: u64 = 1024;
const PACKED_REFS: u64 = 16 << 20;

pub(super) struct Quarantine {
    pub(super) repo: Repository,
    pub(super) dir: PathBuf,
}

impl Quarantine {
    pub(super) fn new(dir: &Path) -> Result<Self, Stop> {
        super::remove(dir)?;
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent).map_err(anyhow::Error::from)?;
        }
        Ok(Self {
            repo: super::init(dir, "main")?,
            dir: dir.to_path_buf(),
        })
    }

    /// Copies the objects of a foreign `.git` in. What has no exact object name
    /// or is no regular file is passed over.
    pub(super) fn take_objects(&self, old_git: &Dir, budget: &mut Budget) -> Result<(), Stop> {
        let objects = old_git.dir(OsStr::new("objects")).map_err(unreadable)?;
        let ours = self.repo.path().join("objects");
        let mut loose = Vec::new();
        for name in objects.names(budget)? {
            let Some(text) = name.to_str() else { continue };
            if text == "pack" {
                self.take_packs(&objects, budget)?;
            } else if is_hex(text, 2) {
                let Ok(dir) = objects.dir(&name) else {
                    continue;
                };
                for rest in dir.names(budget)? {
                    let Some(rest) = rest.to_str().filter(|r| is_hex(r, 38)) else {
                        continue;
                    };
                    if !matches!(dir.kind(OsStr::new(rest)), Ok(Kind::File { .. })) {
                        continue;
                    }
                    let bytes = dir.read(OsStr::new(rest), OBJECT).map_err(unreadable)?;
                    budget.bytes(bytes.len() as u64)?;
                    let to = ours.join(text);
                    std::fs::create_dir_all(&to).map_err(anyhow::Error::from)?;
                    std::fs::write(to.join(rest), bytes).map_err(anyhow::Error::from)?;
                    loose.push(Oid::from_str(&format!("{text}{rest}")).map_err(git)?);
                }
            }
        }
        let odb = self.repo.odb().map_err(git)?;
        odb.refresh().map_err(git)?;
        for id in loose {
            let (len, _) = odb.read_header(id).map_err(damaged)?;
            if len as u64 > OBJECT {
                return Err(Stop::refused(None, "an object is too large"));
            }
            budget.bytes(len as u64)?;
            odb.read(id).map_err(damaged)?;
        }
        Ok(())
    }

    fn take_packs(&self, objects: &Dir, budget: &mut Budget) -> Result<(), Stop> {
        let Ok(packs) = objects.dir(OsStr::new("pack")) else {
            return Ok(());
        };
        let ours = self.repo.path().join("objects/pack");
        std::fs::create_dir_all(&ours).map_err(anyhow::Error::from)?;
        for name in packs.names(budget)? {
            let exact = name
                .to_str()
                .and_then(|n| n.strip_prefix("pack-")?.strip_suffix(".pack"))
                .is_some_and(|n| is_hex(n, 40));
            if !exact || !matches!(packs.kind(&name), Ok(Kind::File { .. })) {
                continue;
            }
            let (file, len) = packs.file(&name).map_err(unreadable)?;
            if len > PACK {
                return Err(Stop::refused(None, "a pack is too large"));
            }
            budget.bytes(len)?;
            let mut indexer = git2::Indexer::new(None, &ours, 0o644, false).map_err(git)?;
            indexer.progress(|p| p.total_objects() <= PACK_OBJECTS);
            let mut file = file.take(len);
            let mut buffer = vec![0u8; 1 << 16];
            loop {
                let n = file.read(&mut buffer).map_err(unreadable)?;
                if n == 0 {
                    break;
                }
                indexer
                    .write_all(&buffer[..n])
                    .map_err(|_| Stop::refused(None, "a pack is damaged"))?;
            }
            indexer.commit().map_err(damaged)?;
        }
        Ok(())
    }

    /// Whether everything `tip` needs beyond `start` is here.
    pub(super) fn holds(&self, tip: Oid, start: Option<Oid>) -> Result<(), Stop> {
        let missing = |_| Stop::refused(None, "objects are missing");
        let mut walk = self.repo.revwalk().map_err(git)?;
        walk.push(tip).map_err(missing)?;
        if let Some(start) = start {
            walk.hide(start).map_err(missing)?;
        }
        let mut pack = self.repo.packbuilder().map_err(git)?;
        pack.insert_walk(&mut walk).map_err(missing)
    }

    /// Whether `id`, a commit or a tag, and all it needs is here.
    pub(super) fn holds_any(&self, id: Oid) -> Result<(), Stop> {
        let missing = |_| Stop::refused(None, "objects are missing");
        let object = self.repo.find_object(id, None).map_err(missing)?;
        match object.peel_to_commit() {
            Ok(commit) => self.holds(commit.id(), None),
            Err(_) => {
                let mut pack = self.repo.packbuilder().map_err(git)?;
                pack.insert_recursive(id, None).map_err(missing)
            }
        }
    }

    /// What only the foreign repository ignores. A file that cannot be read
    /// counts as none.
    pub(super) fn take_excludes(&self, old_git: &Dir) -> Result<(), Stop> {
        let Ok(text) = old_git
            .dir(OsStr::new("info"))
            .and_then(|info| info.read(OsStr::new("exclude"), RULES))
        else {
            return Ok(());
        };
        let info = self.repo.path().join("info");
        std::fs::create_dir_all(&info)
            .and_then(|()| std::fs::write(info.join("exclude"), text))
            .map_err(|e| Stop::Failed(e.into()))
    }

    pub(super) fn close(self) -> Result<(), Stop> {
        drop(self.repo);
        super::remove(&self.dir)
    }
}

fn damaged(_: git2::Error) -> Stop {
    Stop::refused(None, "an object is damaged")
}

pub(super) fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn tip_in(text: &[u8]) -> Option<Oid> {
    let text = std::str::from_utf8(text).ok()?.trim_end();
    is_hex(text, 40).then(|| Oid::from_str(text).ok())?
}

/// The commit `name` stands on in a foreign `.git`, read as text.
pub(super) fn tip_of(old_git: &Dir, name: &str) -> Result<Option<Oid>, Stop> {
    let bad = || Stop::refused(Some(Path::new(name)), "is no branch file");
    let mut parts: Vec<&str> = name.split('/').collect();
    let file = parts.pop().unwrap_or_default();
    if let Some(dir) = old_git.below(parts).map_err(|_| bad())? {
        match dir.kind(OsStr::new(file)) {
            Ok(Kind::File { .. }) => {
                let text = dir.read(OsStr::new(file), REF).map_err(|_| bad())?;
                return tip_in(&text).map(Some).ok_or_else(bad);
            }
            Ok(Kind::Dir) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(bad()),
        }
    }
    Ok(packed_refs(old_git)?.remove(name))
}

fn packed_refs(old_git: &Dir) -> Result<BTreeMap<String, Oid>, Stop> {
    let file = OsStr::new("packed-refs");
    match old_git.kind(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(unreadable(e)),
        Ok(_) => {}
    }
    let text = old_git
        .read(file, PACKED_REFS)
        .map_err(|e| unreadable_at(Some(Path::new("packed-refs")), e))?;
    Ok(String::from_utf8_lossy(&text)
        .lines()
        .filter_map(|line| {
            let (id, name) = line.split_once(' ')?;
            Some((name.to_string(), tip_in(id.as_bytes())?))
        })
        .collect())
}

/// Every ref of a foreign `.git` with a name git allows.
pub(super) fn all_refs(old_git: &Dir, budget: &mut Budget) -> Result<BTreeMap<String, Oid>, Stop> {
    let mut found = packed_refs(old_git)?;
    if let Some(refs) = old_git.below(["refs"]).map_err(unreadable)? {
        loose_refs(&refs, "refs", 0, budget, &mut found)?;
    }
    found.retain(|name, _| name.starts_with("refs/") && git2::Reference::is_valid_name(name));
    Ok(found)
}

fn loose_refs(
    dir: &Dir,
    at: &str,
    depth: usize,
    budget: &mut Budget,
    found: &mut BTreeMap<String, Oid>,
) -> Result<(), Stop> {
    if depth > 32 {
        return Err(Stop::refused(None, "the refs are nested too deep"));
    }
    for name in dir.names(budget)? {
        let Ok(text) = std::str::from_utf8(name.as_bytes()) else {
            continue;
        };
        let path = format!("{at}/{text}");
        match dir.kind(&name).map_err(unreadable)? {
            Kind::Dir => loose_refs(
                &dir.dir(&name).map_err(unreadable)?,
                &path,
                depth + 1,
                budget,
                found,
            )?,
            Kind::File { len, .. } if len <= REF => {
                if let Some(id) = tip_in(&dir.read(&name, REF).map_err(unreadable)?) {
                    found.insert(path, id);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The branch a foreign HEAD names.
pub(super) fn head_of(old_git: &Dir) -> Option<String> {
    let text = old_git.read(OsStr::new("HEAD"), REF).ok()?;
    let branch = std::str::from_utf8(&text)
        .ok()?
        .trim_end()
        .strip_prefix("ref: refs/heads/")?
        .to_string();
    git2::Reference::is_valid_name(&format!("refs/heads/{branch}")).then_some(branch)
}

/// The address of origin in a foreign config, read as text: no include and no
/// other setting of it counts.
pub(super) fn origin_of(old_git: &Dir) -> Option<String> {
    let text = old_git.read(OsStr::new("config"), 1 << 20).ok()?;
    let text = String::from_utf8_lossy(&text);
    let mut in_origin = false;
    let mut url = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_origin = line == "[remote \"origin\"]";
        } else if in_origin {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim().eq_ignore_ascii_case("url") {
                    url = Some(value.trim().trim_matches('"').to_string());
                }
            }
        }
    }
    url.filter(|u| !u.is_empty() && !u.starts_with('-') && !u.chars().any(char::is_control))
}
