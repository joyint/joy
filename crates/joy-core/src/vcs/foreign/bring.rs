// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Brings a part of a copy to another commit in place. What is ignored or not
//! taken yet stays. The part is never opened as a repository: what has to
//! change is planned first, then written file by file.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use git2::{Oid, Repository, Tree};

use super::place::{unreadable_at, Budget, Dir, Kind};
use super::tree::{has_length, is_blob};
use super::{git, is_joy, Stop};
use crate::event_log::files;

const FILE: u64 = 16 << 20;
const DEPTH: usize = super::place::DEPTH;
const LINK: i32 = 0o120000;
const EXEC: i32 = 0o100755;

/// What becomes of the files that are not as the start commit has them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mine {
    /// They stay; one that the new commit has otherwise too ends the whole.
    Code,
    /// Items, jobs and log lines are merged, the rest of `.joy` is reset.
    Items,
    /// `.joy` is reset.
    Taken,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    Stop,
    Keep,
    Reset,
    Items,
    Logs,
}

type Entry = Option<(Oid, i32)>;

/// Name, content and mode.
type Named = (OsString, Oid, i32);

enum Text {
    Blob(Oid),
    Own(Vec<u8>),
}

#[derive(Default)]
struct Plan {
    gone: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    files: Vec<(PathBuf, Text, i32)>,
}

struct Bring<'r> {
    repo: &'r Repository,
    mine: Mine,
    budget: Budget,
    plan: Plan,
}

/// Brings the files of `part` from the tree `old` to `new`. True when anything
/// was written.
pub(super) fn files(
    repo: &Repository,
    part: &Dir,
    old: &Tree<'_>,
    new: &Tree<'_>,
    mine: Mine,
) -> Result<bool, Stop> {
    for (rule, _) in crate::init::GITIGNORE_BASE_ENTRIES {
        repo.add_ignore_rule(rule).map_err(git)?;
    }
    let mut bring = Bring {
        repo,
        mine,
        budget: Budget::new(),
        plan: Plan::default(),
    };
    bring.level(Some(part), Path::new(""), Some(old), Some(new), 0)?;
    bring.plan.write(repo, part)
}

fn entry(tree: Option<&Tree<'_>>, name: &OsStr) -> Entry {
    let found = tree?.get_name_bytes(name.as_bytes())?;
    Some((found.id(), found.filemode()))
}

fn is_tree(entry: Entry) -> bool {
    entry.is_some_and(|(_, mode)| mode == 0o040000)
}

fn is_commit(entry: Entry) -> bool {
    entry.is_some_and(|(_, mode)| mode == 0o160000)
}

fn names_of(tree: Option<&Tree<'_>>) -> Vec<OsString> {
    tree.into_iter()
        .flat_map(|t| t.iter())
        .map(|e| OsStr::from_bytes(e.name_bytes()).to_os_string())
        .collect()
}

fn kind(dir: Option<&Dir>, name: &OsStr, path: &Path) -> Result<Option<Kind>, Stop> {
    match dir.map(|d| d.kind(name)) {
        None => Ok(None),
        Some(Ok(kind)) => Ok(Some(kind)),
        Some(Err(e)) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Some(Err(e)) => Err(unreadable_at(Some(path), e)),
    }
}

impl<'r> Bring<'r> {
    fn rule(&self, path: &Path) -> Rule {
        let mut parts = path.iter();
        if !parts.next().is_some_and(|top| is_joy(top.as_bytes())) {
            return match self.mine {
                Mine::Code => Rule::Stop,
                _ => Rule::Keep,
            };
        }
        let below = parts.next().map(OsStr::as_bytes);
        match (self.mine, below) {
            (Mine::Items, Some(b"items" | b"jobs")) => Rule::Items,
            (Mine::Items, Some(b"logs")) => Rule::Logs,
            _ => Rule::Reset,
        }
    }

    fn tree(&self, entry: Entry) -> Result<Option<Tree<'r>>, Stop> {
        entry
            .filter(|_| is_tree(entry))
            .map(|(id, _)| self.repo.find_tree(id))
            .transpose()
            .map_err(git)
    }

    fn bytes(&self, id: Oid) -> Result<Vec<u8>, Stop> {
        let blob = self.repo.find_blob(id).map_err(git)?;
        Ok(blob.content().to_vec())
    }

    fn ignored(&self, path: &Path) -> Result<bool, Stop> {
        self.repo.is_path_ignored(path).map_err(git)
    }

    fn level(
        &mut self,
        dir: Option<&Dir>,
        at: &Path,
        old: Option<&Tree<'_>>,
        new: Option<&Tree<'_>>,
        depth: usize,
    ) -> Result<(), Stop> {
        if depth > DEPTH {
            return Err(Stop::refused(None, "the directories are nested too deep"));
        }
        let mut names: BTreeSet<OsString> = names_of(old).into_iter().collect();
        names.extend(names_of(new));
        if let Some(dir) = dir {
            if self.rule(at) == Rule::Reset {
                names.extend(dir.names(&mut self.budget)?);
            } else if depth == 0 {
                let here = dir.names(&mut self.budget)?;
                names.extend(here.into_iter().filter(|n| is_joy(n.as_bytes())));
            }
        }
        for name in names {
            self.name(dir, at.join(&name), &name, old, new, depth)?;
        }
        Ok(())
    }

    fn name(
        &mut self,
        dir: Option<&Dir>,
        path: PathBuf,
        name: &OsStr,
        old: Option<&Tree<'_>>,
        new: Option<&Tree<'_>>,
        depth: usize,
    ) -> Result<(), Stop> {
        let (was, wanted) = (entry(old, name), entry(new, name));
        let rule = self.rule(&path);
        if was == wanted && rule != Rule::Reset {
            return Ok(());
        }
        let here = kind(dir, name, &path)?;
        if is_commit(wanted) {
            if here.is_none() {
                self.plan.dirs.push(path);
            }
            return Ok(());
        }
        if is_commit(was) && wanted.is_none() {
            return Ok(());
        }
        let (below_old, below_new) = (self.tree(was)?, self.tree(wanted)?);
        match here {
            Some(Kind::Dir) => {
                let inner = dir.map(|d| d.dir(name)).transpose();
                let inner = inner.map_err(|e| unreadable_at(Some(&path), e))?;
                let inner = inner.as_ref();
                let of_items = rule == Rule::Items && depth == 1;
                if let (Some(inner), true, true) = (inner, of_items, below_new.is_some()) {
                    return self.items(inner, &path, below_old.as_ref(), below_new.as_ref());
                }
                if wanted.is_none() && below_old.is_none() && self.ignored(&path.join(""))? {
                    return Ok(());
                }
                if wanted.is_none() || below_new.is_some() {
                    return self.level(
                        inner,
                        &path,
                        below_old.as_ref(),
                        below_new.as_ref(),
                        depth + 1,
                    );
                }
                let as_it_was = match (inner, below_old.as_ref()) {
                    (Some(inner), Some(old)) => self.unchanged(inner, &path, old, depth + 1)?,
                    _ => false,
                };
                self.over(path, rule, wanted, as_it_was)
            }
            None if is_tree(was) || below_new.is_some() => {
                let gone = is_tree(was) && below_new.is_none();
                if gone {
                    return self.over(path, rule, wanted, false);
                }
                self.level(
                    None,
                    &path,
                    below_old.as_ref(),
                    below_new.as_ref(),
                    depth + 1,
                )
            }
            here => {
                let (Some(_), true) = (&here, is_tree(was) || below_new.is_some()) else {
                    return self.leaf(dir, path, name, rule, was, wanted, here);
                };
                if self.same(dir, name, &path, wanted)? {
                    return Ok(());
                }
                let as_it_was = self.same(dir, name, &path, was)?;
                self.over(path, rule, wanted, as_it_was)
            }
        }
    }

    /// A whole entry gives way to `wanted`, a file or a directory.
    fn over(
        &mut self,
        path: PathBuf,
        rule: Rule,
        wanted: Entry,
        as_it_was: bool,
    ) -> Result<(), Stop> {
        if !as_it_was {
            match rule {
                Rule::Stop if wanted.is_some() => return Err(both(&path)),
                Rule::Stop | Rule::Keep => return Ok(()),
                Rule::Reset if wanted.is_none() && self.ignored(&path)? => return Ok(()),
                Rule::Reset | Rule::Items | Rule::Logs => {}
            }
        }
        self.plan.gone.push(path.clone());
        match self.tree(wanted)? {
            Some(tree) => self.level(None, &path, None, Some(&tree), 1),
            None => {
                self.put(path, wanted);
                Ok(())
            }
        }
    }

    fn put(&mut self, path: PathBuf, wanted: Entry) {
        if let Some((id, mode)) = wanted {
            self.plan.files.push((path, Text::Blob(id), mode));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn leaf(
        &mut self,
        dir: Option<&Dir>,
        path: PathBuf,
        name: &OsStr,
        rule: Rule,
        was: Entry,
        wanted: Entry,
        here: Option<Kind>,
    ) -> Result<(), Stop> {
        if self.same(dir, name, &path, wanted)? {
            return Ok(());
        }
        let as_it_was = self.same(dir, name, &path, was)?;
        if !as_it_was {
            match rule {
                Rule::Stop => return Err(both(&path)),
                Rule::Keep => return Ok(()),
                Rule::Items if wanted.is_none() => return Ok(()),
                Rule::Reset if wanted.is_none() && self.ignored(&path)? => return Ok(()),
                Rule::Logs => {
                    if let (Some(dir), Some(Kind::File { .. })) = (dir, &here) {
                        if let Some(text) = self.log(dir, name, was, wanted)? {
                            self.plan.files.push((path, Text::Own(text), 0o100644));
                            return Ok(());
                        }
                    }
                }
                Rule::Reset | Rule::Items => {}
            }
        }
        if wanted.is_none() || here.is_some_and(|k| !matches!(k, Kind::File { .. })) {
            self.plan.gone.push(path.clone());
        }
        self.put(path, wanted);
        Ok(())
    }

    /// Whether the entry has the content and the mode of `other`.
    fn same(
        &mut self,
        dir: Option<&Dir>,
        name: &OsStr,
        path: &Path,
        other: Entry,
    ) -> Result<bool, Stop> {
        let here = kind(dir, name, path)?;
        let (Some(dir), Some(here)) = (dir, here) else {
            return Ok(other.is_none());
        };
        let Some((id, mode)) = other else {
            return Ok(false);
        };
        let fault = |e| unreadable_at(Some(path), e);
        match here {
            Kind::File { exec } if mode & 0o170000 == 0o100000 => {
                if exec != (mode == EXEC) {
                    return Ok(false);
                }
                let (file, len) = dir.file(name).map_err(fault)?;
                if !has_length(self.repo, id, len)? {
                    return Ok(false);
                }
                self.budget.bytes(len)?;
                is_blob(self.repo, id, file, len)
            }
            Kind::Link if mode == LINK => Ok(dir.link(name).map_err(fault)? == self.bytes(id)?),
            _ => Ok(false),
        }
    }

    /// Whether the directory holds what `old` has and nothing more.
    fn unchanged(
        &mut self,
        dir: &Dir,
        at: &Path,
        old: &Tree<'_>,
        depth: usize,
    ) -> Result<bool, Stop> {
        let here = dir.names(&mut self.budget)?;
        if depth > DEPTH || here.len() != old.len() {
            return Ok(false);
        }
        for name in here {
            let was = entry(Some(old), &name);
            let path = at.join(&name);
            let alike = match self.tree(was)? {
                Some(tree) => match dir.dir(&name) {
                    Ok(inner) => self.unchanged(&inner, &path, &tree, depth + 1)?,
                    Err(_) => false,
                },
                None => self.same(Some(dir), &name, &path, was)?,
            };
            if !alike {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The log file with the lines of both sides, or with only the lines that
    /// were added here when the project has put the file away.
    fn log(
        &self,
        dir: &Dir,
        name: &OsStr,
        was: Entry,
        wanted: Entry,
    ) -> Result<Option<Vec<u8>>, Stop> {
        let Some(mine) = text(dir.read(name, FILE).ok()) else {
            return Ok(None);
        };
        let of = |entry: Entry| -> Result<Option<String>, Stop> {
            let Some((id, _)) = entry else {
                return Ok(None);
            };
            Ok(text(Some(self.bytes(id)?)))
        };
        if let Some(theirs) = of(wanted)? {
            return Ok(Some(files::merge_writer_file(&theirs, &mine).into_bytes()));
        }
        let old = of(was)?.unwrap_or_default();
        let (old, mine) = (files::split(&old), files::split(&mine));
        let (Some(branch), Some(day)) = (mine.header.first(), mine.header.get(1)) else {
            return Ok(None);
        };
        let Some(added) = mine.events.strip_prefix(&old.events[..]) else {
            return Ok(None);
        };
        Ok((!added.is_empty()).then(|| files::render_writer(branch, day, added).into_bytes()))
    }

    /// A directory of items, each merged by its id: a file is renamed with its
    /// title.
    fn items(
        &mut self,
        dir: &Dir,
        at: &Path,
        old: Option<&Tree<'_>>,
        new: Option<&Tree<'_>>,
    ) -> Result<(), Stop> {
        let mut changed: BTreeMap<String, [Option<Named>; 2]> = BTreeMap::new();
        for (side, tree, other) in [(0, old, new), (1, new, old)] {
            for name in names_of(tree) {
                let Some((id, mode)) = entry(tree, &name).filter(|e| !is_tree(Some(*e))) else {
                    continue;
                };
                if entry(other, &name) != Some((id, mode)) {
                    let key = key_of(&self.bytes(id)?, &name);
                    changed.entry(key).or_default()[side] = Some((name, id, mode));
                }
            }
        }
        if changed.is_empty() {
            return Ok(());
        }
        let mut added: BTreeMap<String, OsString> = BTreeMap::new();
        for name in dir.names(&mut self.budget)? {
            if entry(old, &name).is_none() {
                if let Ok(bytes) = dir.read(&name, FILE) {
                    added.insert(key_of(&bytes, &name), name);
                }
            }
        }
        for (key, [was, wanted]) in changed {
            self.item(dir, at, was, wanted, added.get(&key))?;
        }
        Ok(())
    }

    fn item(
        &mut self,
        dir: &Dir,
        at: &Path,
        was: Option<Named>,
        wanted: Option<Named>,
        added: Option<&OsString>,
    ) -> Result<(), Stop> {
        let entry = |side: &Option<Named>| side.as_ref().map(|s| (s.1, s.2));
        let old_name = was.as_ref().map(|s| s.0.clone());
        let stands = match &old_name {
            Some(name) => kind(Some(dir), name, &at.join(name))?.is_some(),
            None => false,
        };
        let name = if stands { old_name.as_ref() } else { added };
        let Some(name) = name else {
            if let Some((name, id, mode)) = wanted {
                self.plan.files.push((at.join(name), Text::Blob(id), mode));
            }
            return Ok(());
        };
        let path = at.join(name);
        let own =
            Some(name) != old_name.as_ref() || !self.same(Some(dir), name, &path, entry(&was))?;
        let Some((new_name, id, mode)) = wanted else {
            if !own {
                self.plan.gone.push(path);
            }
            return Ok(());
        };
        if new_name == *name && self.same(Some(dir), name, &path, Some((id, mode)))? {
            return Ok(());
        }
        let renamed = old_name.as_ref().is_some_and(|old| *old != new_name);
        let target = at.join(if renamed || !own { &new_name } else { name });
        if target != path {
            self.plan.gone.push(path.clone());
        }
        if !own {
            self.plan.files.push((target, Text::Blob(id), mode));
            return Ok(());
        }
        let Ok(mine) = dir.read(name, FILE) else {
            self.plan.gone.push(path);
            self.plan
                .files
                .push((at.join(&new_name), Text::Blob(id), mode));
            return Ok(());
        };
        let base = match &was {
            Some((_, id, _)) => self.bytes(*id)?,
            None => Vec::new(),
        };
        let merged = merged(&target, &base, &self.bytes(id)?, &mine).unwrap_or(mine);
        self.plan.files.push((target, Text::Own(merged), 0o100644));
        Ok(())
    }
}

fn both(path: &Path) -> Stop {
    Stop::refused(
        Some(path),
        "was changed in the copy and in the project, and the change in the copy is not taken yet",
    )
}

fn text(bytes: Option<Vec<u8>>) -> Option<String> {
    String::from_utf8(bytes?).ok()
}

/// The id an item file names, else its own name.
fn key_of(bytes: &[u8], name: &OsStr) -> String {
    serde_yaml_ng::from_slice::<serde_yaml_ng::Value>(bytes)
        .ok()
        .and_then(|doc| Some(doc.get("id")?.as_str()?.to_string()))
        .unwrap_or_else(|| name.to_string_lossy().into_owned())
}

fn merged(path: &Path, base: &[u8], theirs: &[u8], mine: &[u8]) -> Option<Vec<u8>> {
    let side = |bytes: &[u8]| {
        let sealed = crate::merge::is_joycrypt_blob(bytes);
        text((!sealed).then(|| bytes.to_vec()))
    };
    let text = crate::merge::merge_yaml_doc(&side(base)?, &side(theirs)?, &side(mine)?).ok()?;
    Some(crate::items::merged_file_text(path.to_str()?, text).into_bytes())
}

fn at(root: &Dir, path: &Path, make: bool) -> io::Result<Option<Dir>> {
    let mut dir = root.again()?;
    for part in path.iter() {
        dir = match dir.dir(part) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !make {
                    return Ok(None);
                }
                dir.make(part)?
            }
            other => other?,
        };
    }
    Ok(Some(dir))
}

/// Writes one file below `root`, its directories made on the way.
pub(super) fn write(root: &Dir, path: &Path, bytes: &[u8], exec: bool) -> Result<(), Stop> {
    let (parent, name) = (path.parent(), path.file_name());
    let (Some(parent), Some(name)) = (parent, name) else {
        return Err(anyhow::anyhow!("no place to write").into());
    };
    at(root, parent, true)
        .and_then(|dir| dir.map_or(Ok(()), |dir| dir.write(name, bytes, exec)))
        .map_err(|e| unwritten(path, e))
}

fn unwritten(path: &Path, e: io::Error) -> Stop {
    let path = path.display().to_string();
    Stop::Failed(anyhow::Error::new(e).context(format!("{path} in the copy could not be written")))
}

impl Plan {
    fn write(self, repo: &Repository, part: &Dir) -> Result<bool, Stop> {
        let any = !(self.gone.is_empty() && self.dirs.is_empty() && self.files.is_empty());
        for path in &self.gone {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                continue;
            };
            if let Some(dir) = at(part, parent, false).map_err(|e| unwritten(path, e))? {
                dir.remove(name)?;
            }
            let mut empty = parent;
            while let (Some(above), Some(name)) = (empty.parent(), empty.file_name()) {
                match at(part, above, false) {
                    Ok(Some(dir)) if dir.remove_empty(name).is_ok() => empty = above,
                    _ => break,
                }
            }
        }
        for path in &self.dirs {
            at(part, path, true).map_err(|e| unwritten(path, e))?;
        }
        for (path, text, mode) in self.files {
            let bytes = match text {
                Text::Own(bytes) => bytes,
                Text::Blob(id) => repo.find_blob(id).map_err(git)?.content().to_vec(),
            };
            if mode == LINK {
                let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                    continue;
                };
                at(part, parent, true)
                    .and_then(|dir| dir.map_or(Ok(()), |dir| dir.write_link(name, &bytes)))
                    .map_err(|e| unwritten(&path, e))?;
            } else {
                write(part, &path, &bytes, mode == EXEC)?;
            }
        }
        Ok(any)
    }
}

/// Lets the branch of the copy stand on `tip`, whose objects and index are in
/// `fresh`, a repository of our own.
pub(super) fn point(part: &Dir, fresh: &Repository, branch: &str, tip: Oid) -> Result<(), Stop> {
    let own = part
        .dir(OsStr::new(".git"))
        .map_err(|e| unreadable_at(Some(Path::new(".git")), e))?;
    let packs = fresh.path().join("objects/pack");
    for file in std::fs::read_dir(&packs).into_iter().flatten().flatten() {
        let bytes = std::fs::read(file.path()).map_err(anyhow::Error::from)?;
        let to = Path::new("objects/pack").join(file.file_name());
        write(&own, &to, &bytes, false)?;
    }
    write(
        &own,
        &Path::new("refs/heads").join(branch),
        format!("{tip}\n").as_bytes(),
        false,
    )?;
    write(
        &own,
        Path::new("HEAD"),
        format!("ref: refs/heads/{branch}\n").as_bytes(),
        false,
    )?;
    let index = std::fs::read(fresh.path().join("index")).map_err(anyhow::Error::from)?;
    write(&own, Path::new("index"), &index, false)
}
