// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The files of a foreign directory as a git tree.

use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use git2::{ObjectType, Oid, Repository, Tree, TreeEntry};
use sha1::{Digest, Sha1};

use super::place::{unreadable, unreadable_at, Budget, Dir, Kind, DEPTH, PATH};
use super::quarantine::OBJECT;
use super::{git, Stop};

pub(super) const RULES: u64 = 256 << 10;

pub(super) struct Files<'a> {
    /// Where the objects go, and where the tree compared with is.
    pub(super) into: &'a Repository,
    /// A repository of our own whose working tree receives the ignore and
    /// attribute files met on the way, so git's rules are asked there.
    pub(super) rules: &'a Repository,
    pub(super) budget: Budget,
}

fn named(name: &OsStr, what: &str) -> bool {
    name.as_bytes().eq_ignore_ascii_case(what.as_bytes())
}

impl Files<'_> {
    /// None for a directory with nothing git would keep.
    pub(super) fn tree(
        &mut self,
        dir: &Dir,
        at: &Path,
        old: Option<&Tree<'_>>,
        depth: usize,
    ) -> Result<Option<Oid>, Stop> {
        if depth > DEPTH || at.as_os_str().len() > PATH {
            return Err(Stop::refused(None, "the directories are nested too deep"));
        }
        for rules in [".gitignore", ".gitattributes"] {
            self.learn(dir, at, rules)?;
        }
        let mut tree = self.into.treebuilder(None).map_err(git)?;
        let refuse = |path: &Path| {
            let path = path.to_path_buf();
            move |_: git2::Error| Stop::refused(Some(&path), "has a name git does not take")
        };
        for name in dir.names(&mut self.budget)? {
            if named(&name, ".git") || (depth == 0 && named(&name, ".joy")) {
                continue;
            }
            let path = at.join(&name);
            let before = old.and_then(|t| t.get_name_bytes(name.as_bytes()));
            let kind = dir.kind(&name).map_err(|e| unreadable_at(Some(&path), e))?;
            if before.is_none() && self.ignored(&path, matches!(kind, Kind::Dir))? {
                continue;
            }
            let (id, mode) = match kind {
                Kind::Dir => match &before {
                    Some(b) if b.kind() == Some(ObjectType::Commit) => (b.id(), b.filemode()),
                    _ => {
                        let inner = dir.dir(&name).map_err(|e| unreadable_at(Some(&path), e))?;
                        let below = before
                            .as_ref()
                            .filter(|b| b.kind() == Some(ObjectType::Tree))
                            .map(|b| self.into.find_tree(b.id()))
                            .transpose()
                            .map_err(git)?;
                        match self.tree(&inner, &path, below.as_ref(), depth + 1)? {
                            Some(id) => (id, 0o040000),
                            None => continue,
                        }
                    }
                },
                Kind::File { exec, .. } => {
                    let id = self.blob(dir, &name, &path, before.as_ref())?;
                    (id, if exec { 0o100755 } else { 0o100644 })
                }
                Kind::Link => {
                    let target = dir.link(&name).map_err(|e| unreadable_at(Some(&path), e))?;
                    (self.into.blob(&target).map_err(git)?, 0o120000)
                }
                Kind::Other => continue,
            };
            tree.insert(name.as_os_str(), id, mode)
                .map_err(refuse(&path))?;
        }
        if depth == 0 {
            for kept in old.into_iter().flat_map(|t| t.iter()) {
                let name = OsStr::from_bytes(kept.name_bytes());
                if named(name, ".joy") {
                    tree.insert(name, kept.id(), kept.filemode())
                        .map_err(refuse(Path::new(name)))?;
                }
            }
        }
        if tree.is_empty() && depth > 0 {
            return Ok(None);
        }
        tree.write().map(Some).map_err(git)
    }

    fn learn(&self, dir: &Dir, at: &Path, name: &str) -> Result<(), Stop> {
        let name = OsStr::new(name);
        if !matches!(dir.kind(name), Ok(Kind::File { .. })) {
            return Ok(());
        }
        let text = dir
            .read(name, RULES)
            .map_err(|e| unreadable_at(Some(&at.join(name)), e))?;
        let to = self
            .rules
            .workdir()
            .ok_or_else(|| anyhow::anyhow!("no place for the rules"))?
            .join(at);
        std::fs::create_dir_all(&to).map_err(anyhow::Error::from)?;
        std::fs::write(to.join(name), text).map_err(anyhow::Error::from)?;
        Ok(())
    }

    fn ignored(&self, path: &Path, is_dir: bool) -> Result<bool, Stop> {
        let mut text = path.as_os_str().to_os_string();
        if is_dir {
            text.push("/");
        }
        self.rules.is_path_ignored(Path::new(&text)).map_err(git)
    }

    fn blob(
        &mut self,
        dir: &Dir,
        name: &OsStr,
        path: &Path,
        before: Option<&TreeEntry<'_>>,
    ) -> Result<Oid, Stop> {
        let (file, len) = dir.file(name).map_err(|e| unreadable_at(Some(path), e))?;
        self.budget.bytes(len)?;
        if let Some(before) = before.filter(|b| b.kind() == Some(ObjectType::Blob)) {
            if is_blob(self.into, before.id(), file, len)? {
                return Ok(before.id());
            }
        }
        let filter = self
            .rules
            .get_attr(path, "filter", git2::AttrCheckFlags::default())
            .map_err(git)?;
        if filter.is_some_and(|f| !f.is_empty()) {
            return Err(Stop::refused(
                Some(path),
                "is governed by an external content filter",
            ));
        }
        let bytes = dir
            .read(name, OBJECT)
            .map_err(|e| unreadable_at(Some(path), e))?;
        self.into.blob(&bytes).map_err(git)
    }
}

pub(super) fn has_length(repo: &Repository, id: Oid, len: u64) -> Result<bool, Stop> {
    let odb = repo.odb().map_err(git)?;
    let (size, _) = odb.read_header(id).map_err(git)?;
    Ok(size as u64 == len)
}

/// Whether the open file has the content of the blob `id`.
pub(super) fn is_blob(
    repo: &Repository,
    id: Oid,
    file: std::fs::File,
    len: u64,
) -> Result<bool, Stop> {
    if !has_length(repo, id, len)? {
        return Ok(false);
    }
    let mut hash = Sha1::new();
    hash.update(format!("blob {len}\0"));
    let mut file = file.take(len);
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buffer).map_err(unreadable)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash.finalize().as_slice() == id.as_bytes())
}
