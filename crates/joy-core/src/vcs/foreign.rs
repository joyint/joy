// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Copies of a repository for work that happens elsewhere, and taking the
//! result back as foreign input: no path of a copy is ever opened as a
//! repository.

use std::path::Path;

use serde::{Deserialize, Serialize};

pub struct CopyPlan<'a> {
    pub repo: &'a Path,
    pub branch: &'a str,
    pub base: &'a str,
}

/// What a copy was made from. Kept outside the copy.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CopyFacts {
    pub branch: String,
    pub base: String,
    pub code_start: String,
    pub items_start: String,
}

/// Makes what is missing of `worktree` and `joywork` in `into`.
pub fn make_copy(
    _plan: &CopyPlan,
    _into: &Path,
    _known: Option<&CopyFacts>,
) -> anyhow::Result<CopyFacts> {
    anyhow::bail!("not built yet")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    Unchanged,
    Moved { tip: String },
    Refused { path: Option<String>, why: String },
}

/// Takes the commits and the left-over files of `worktree` onto the branch.
pub fn take_branch(
    _repo: &Path,
    _copy: &Path,
    _facts: &CopyFacts,
    _quarantine: &Path,
    _author: (&str, &str),
    _message: &str,
) -> anyhow::Result<Taken> {
    anyhow::bail!("not built yet")
}

/// Whose item changes are taken: the job's own member, for the job and the
/// items of its scope.
pub struct ItemRights<'a> {
    pub job: &'a str,
    pub member: &'a str,
    pub scope: &'a [String],
}

/// Takes the item changes of `joywork` onto the base branch.
pub fn take_items(
    _repo: &Path,
    _copy: &Path,
    _facts: &CopyFacts,
    _rights: &ItemRights,
    _author: (&str, &str),
    _message: &str,
) -> anyhow::Result<Taken> {
    anyhow::bail!("not built yet")
}

/// Makes `joywork` anew from the base branch; returns its start commit.
pub fn renew_items(_repo: &Path, _copy: &Path, _facts: &CopyFacts) -> anyhow::Result<String> {
    anyhow::bail!("not built yet")
}

/// A new repository at `into` from a foreign `.git`: objects through a
/// quarantine, refs as plain text, the address of origin and nothing else of
/// its settings.
pub fn adopt(_old_git: &Path, _into: &Path) -> anyhow::Result<()> {
    anyhow::bail!("not built yet")
}

/// The files of `dir` as a commit on `branch`, links as links.
pub fn commit_tree(
    _repo: &Path,
    _dir: &Path,
    _branch: &str,
    _author: (&str, &str),
    _message: &str,
) -> anyhow::Result<Option<String>> {
    anyhow::bail!("not built yet")
}
