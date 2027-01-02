// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Copies of a repository for work that happens elsewhere, and taking the
//! result back as foreign input: no path of a copy is ever opened as a
//! repository.

#![cfg(unix)]

mod items;
mod place;
mod quarantine;
mod tree;

#[cfg(test)]
mod tests;

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};

use git2::{Oid, Repository, Signature};
use serde::{Deserialize, Serialize};

use super::forge;
use place::{unreadable_at, Budget, Dir};
use quarantine::Quarantine;
use tree::Files;

const CODE: &str = "worktree";
const ITEMS: &str = "joywork";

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    Unchanged,
    Moved { tip: String },
    Refused { path: Option<String>, why: String },
}

/// Whose item changes are taken: the job's own member, for the job and the
/// items of its scope.
pub struct ItemRights<'a> {
    pub job: &'a str,
    pub member: &'a str,
    pub scope: &'a [String],
}

/// Why a take-over ends early: the copy holds what is not taken, or something
/// of our own failed.
enum Stop {
    Refused(Option<PathBuf>, String),
    Failed(anyhow::Error),
}

impl Stop {
    fn refused(path: Option<&Path>, why: &str) -> Self {
        Self::Refused(path.map(Path::to_path_buf), why.to_string())
    }

    fn into_error(self) -> anyhow::Error {
        match self {
            Self::Failed(e) => e,
            Self::Refused(Some(path), why) => anyhow::anyhow!("{} {why}", path.display()),
            Self::Refused(None, why) => anyhow::anyhow!(why),
        }
    }
}

impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Self {
        Self::Failed(e)
    }
}

fn git(e: git2::Error) -> Stop {
    Stop::Failed(anyhow::anyhow!("git: {}", e.message()))
}

fn taken(result: Result<Taken, Stop>) -> anyhow::Result<Taken> {
    match result {
        Err(Stop::Refused(path, why)) => Ok(Taken::Refused {
            path: path.map(|p| p.to_string_lossy().into_owned()),
            why,
        }),
        Err(Stop::Failed(e)) => Err(e),
        Ok(taken) => Ok(taken),
    }
}

/// Makes what is missing of `worktree` and `joywork` in `into`, and the local
/// branch. A part that was made from another start than today's counts as
/// missing.
pub fn make_copy(
    plan: &CopyPlan,
    into: &Path,
    known: Option<&CopyFacts>,
) -> anyhow::Result<CopyFacts> {
    make(plan, into, known).map_err(Stop::into_error)
}

fn make(plan: &CopyPlan, into: &Path, known: Option<&CopyFacts>) -> Result<CopyFacts, Stop> {
    let repo = ours(plan.repo)?;
    if plan.branch == plan.base || default_branches(&repo).iter().any(|b| b == plan.branch) {
        return Err(anyhow::anyhow!(
            "{} is the branch the project works on and cannot be the branch of a job",
            plan.branch
        )
        .into());
    }
    let items_start = tip_here(&repo, plan.base)
        .ok_or_else(|| anyhow::anyhow!("there is no branch {}", plan.base))?;
    let code_start = tip_here(&repo, plan.branch).unwrap_or(items_start);
    std::fs::create_dir_all(into).map_err(anyhow::Error::from)?;
    let known = known.filter(|k| k.branch == plan.branch && k.base == plan.base);

    for (name, branch, start, was) in [
        (CODE, plan.branch, code_start, known.map(|k| &k.code_start)),
        (ITEMS, plan.base, items_start, known.map(|k| &k.items_start)),
    ] {
        let stands = std::fs::symlink_metadata(into.join(name)).is_ok_and(|m| m.is_dir());
        if !stands || was.is_none_or(|was| *was != start.to_string()) {
            fill(&repo, into, name, branch, start)?;
        }
    }
    let refname = format!("refs/heads/{}", plan.branch);
    if repo.refname_to_id(&refname).is_err() {
        repo.reference(&refname, code_start, false, "joy-vcs: a job starts")
            .map_err(git)?;
    }
    Ok(CopyFacts {
        branch: plan.branch.to_string(),
        base: plan.base.to_string(),
        code_start: code_start.to_string(),
        items_start: items_start.to_string(),
    })
}

/// A repository of its own at `into/name` with `start` and what it needs.
fn fill(from: &Repository, into: &Path, name: &str, branch: &str, start: Oid) -> Result<(), Stop> {
    let fresh = into.join(format!(".{name}.new"));
    remove(&fresh)?;
    let copy = init(&fresh, branch)?;
    send(from, &copy, &[start], None)?;
    copy.reference(
        &format!("refs/heads/{branch}"),
        start,
        false,
        "joy-vcs: copy",
    )
    .map_err(git)?;
    check_out(&copy, branch, true)?;
    drop(copy);
    let place = into.join(name);
    remove(&place)?;
    std::fs::rename(&fresh, &place).map_err(anyhow::Error::from)?;
    Ok(())
}

/// The work tree is written as the objects have it: a take-over reads it back
/// without filters.
fn check_out(repo: &Repository, branch: &str, raw: bool) -> Result<(), Stop> {
    let mut how = git2::build::CheckoutBuilder::new();
    how.force().disable_filters(raw);
    repo.set_head(&format!("refs/heads/{branch}"))
        .and_then(|()| repo.checkout_head(Some(&mut how)))
        .map_err(git)
}

fn init(at: &Path, branch: &str) -> Result<Repository, Stop> {
    let mut options = git2::RepositoryInitOptions::new();
    options
        .external_template(false)
        .no_reinit(true)
        .initial_head(branch);
    Repository::init_opts(at, &options).map_err(git)
}

/// Sends `tips` with what they need beyond `have`, and nothing else. libgit2's
/// local transport always sends every branch, so the pack is built here.
fn send(from: &Repository, into: &Repository, tips: &[Oid], have: Option<Oid>) -> Result<(), Stop> {
    let mut walk = from.revwalk().map_err(git)?;
    let mut pack = from.packbuilder().map_err(git)?;
    for tip in tips {
        let object = from.find_object(*tip, None).map_err(git)?;
        if object.as_commit().is_none() {
            pack.insert_recursive(*tip, None).map_err(git)?;
        }
        if let Ok(commit) = object.peel_to_commit() {
            walk.push(commit.id()).map_err(git)?;
        }
    }
    if let Some(have) = have {
        walk.hide(have).map_err(git)?;
    }
    pack.insert_walk(&mut walk).map_err(git)?;
    if pack.object_count() == 0 {
        return Ok(());
    }
    let odb = into.odb().map_err(git)?;
    let mut writer = odb.packwriter().map_err(git)?;
    let mut fault = None;
    let sent = pack.foreach(|bytes| match writer.write_all(bytes) {
        Ok(()) => true,
        Err(e) => {
            fault = Some(e);
            false
        }
    });
    if let Some(e) = fault {
        return Err(anyhow::Error::from(e).into());
    }
    sent.and_then(|()| writer.commit()).map_err(git)?;
    Ok(())
}

/// One of our own repositories.
fn ours(dir: &Path) -> Result<Repository, Stop> {
    if !forge::is_worktree(dir) {
        return Err(anyhow::anyhow!("this is no working tree of a repository").into());
    }
    Repository::open(dir).map_err(git)
}

fn remote_name(repo: &Repository) -> Option<String> {
    let names = repo.remotes().ok()?;
    let names: Vec<&str> = (0..names.len())
        .filter_map(|i| names.get(i).ok().flatten())
        .collect();
    let name = names.iter().find(|n| **n == "origin").or(names.first())?;
    Some((*name).to_string())
}

fn default_branches(repo: &Repository) -> Vec<String> {
    let mut found = Vec::new();
    let named = |name: &str, prefix: &str| {
        let head = repo.find_reference(name).ok()?;
        let target = head.symbolic_target().ok().flatten()?;
        target.strip_prefix(prefix).map(str::to_string)
    };
    found.extend(named("HEAD", "refs/heads/"));
    if let Some(remote) = remote_name(repo) {
        let prefix = format!("refs/remotes/{remote}/");
        found.extend(named(&format!("{prefix}HEAD"), &prefix));
    }
    found
}

/// The local branch, else the one the forge has.
fn tip_here(repo: &Repository, branch: &str) -> Option<Oid> {
    repo.refname_to_id(&format!("refs/heads/{branch}"))
        .ok()
        .or_else(|| {
            let remote = remote_name(repo)?;
            repo.refname_to_id(&format!("refs/remotes/{remote}/{branch}"))
                .ok()
        })
}

fn start_of(text: &str) -> Result<Oid, Stop> {
    Oid::from_str(text).map_err(git)
}

fn remove(path: &Path) -> Result<(), Stop> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(anyhow::anyhow!("no place to clear").into());
    };
    match Dir::open(parent) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(anyhow::Error::from(e).into()),
        Ok(dir) => dir.remove(name),
    }
}

fn signature(repo: &Path, author: (&str, &str)) -> Result<Signature<'static>, Stop> {
    let project = crate::store::load_project(repo).ok();
    let (name, email) = forge::member_signature(project.as_ref(), author.1, Some(author.0))
        .map_err(anyhow::Error::from)?;
    Signature::now(&name, &email).map_err(git)
}

/// Takes the commits and the left-over files of `worktree` onto the branch.
/// `quarantine` is a place of our own that is gone afterwards. When left-over
/// files were committed, `worktree` lacks that commit and is removed, so the
/// next [`make_copy`] makes it anew.
pub fn take_branch(
    repo: &Path,
    copy: &Path,
    facts: &CopyFacts,
    quarantine: &Path,
    author: (&str, &str),
    message: &str,
) -> anyhow::Result<Taken> {
    let result = branch_taken(repo, copy, facts, quarantine, author, message);
    let cleared = remove(quarantine);
    let result = taken(result)?;
    cleared.map_err(Stop::into_error)?;
    Ok(result)
}

fn branch_taken(
    repo_dir: &Path,
    copy: &Path,
    facts: &CopyFacts,
    quarantine: &Path,
    author: (&str, &str),
    message: &str,
) -> Result<Taken, Stop> {
    let repo = ours(repo_dir)?;
    let start = start_of(&facts.code_start)?;
    let refname = format!("refs/heads/{}", facts.branch);
    let part = |dir: &Dir, name: &str| {
        dir.dir(OsStr::new(name))
            .map_err(|e| unreadable_at(Some(Path::new(name)), e))
    };
    let copy = Dir::open(copy).map_err(|e| unreadable_at(None, e))?;
    let worktree = part(&copy, CODE)?;
    let foreign = part(&worktree, ".git")?;
    let tip = quarantine::tip_of(&foreign, &refname)?
        .ok_or_else(|| Stop::refused(None, "the branch of the job is gone"))?;

    let held = Quarantine::new(quarantine)?;
    let mut budget = Budget::new();
    held.take_objects(&foreign, &mut budget)?;
    held.holds(tip, None)?;
    if tip != start && !held.repo.graph_descendant_of(tip, start).unwrap_or(false) {
        return Err(Stop::refused(
            None,
            "the branch no longer holds the commit it started from",
        ));
    }
    keeps_joy(&held.repo, start, tip)?;
    held.take_excludes(&foreign)?;

    let before = held.repo.find_commit(tip).map_err(git)?;
    let old = before.tree().map_err(git)?;
    let mut files = Files {
        into: &held.repo,
        rules: &held.repo,
        with_joy: false,
        budget,
    };
    let tree = files
        .tree(&worktree, Path::new(""), Some(&old), 0)?
        .ok_or_else(|| anyhow::anyhow!("the working tree gave no tree"))?;
    let left_over = tree != old.id();
    let new = if left_over {
        let who = signature(repo_dir, author)?;
        let tree = held.repo.find_tree(tree).map_err(git)?;
        held.repo
            .commit(None, &who, &who, message, &tree, &[&before])
            .map_err(git)?
    } else {
        tip
    };

    if repo.refname_to_id(&refname).ok() != Some(start) {
        return Err(Stop::refused(
            None,
            "the branch moved in the project while the round ran",
        ));
    }
    if new == start {
        return Ok(Taken::Unchanged);
    }
    send(&held.repo, &repo, &[new], Some(start))?;
    repo.reference_matching(&refname, new, true, start, "joy-vcs: take a copy")
        .map_err(git)?;
    if left_over {
        copy.remove(OsStr::new(CODE))?;
    }
    Ok(Taken::Moved {
        tip: new.to_string(),
    })
}

/// Every new commit has the `.joy` of the start commit, in any spelling.
fn keeps_joy(repo: &Repository, start: Oid, tip: Oid) -> Result<(), Stop> {
    let joy = |commit: Oid| -> Result<_, Stop> {
        let tree = repo
            .find_commit(commit)
            .and_then(|c| c.tree())
            .map_err(git)?;
        let held: Vec<_> = tree
            .iter()
            .filter(|e| e.name_bytes().eq_ignore_ascii_case(b".joy"))
            .map(|e| (e.name_bytes().to_vec(), e.id(), e.filemode_raw()))
            .collect();
        Ok((tree, held))
    };
    let (old_tree, old) = joy(start)?;
    let mut walk = repo.revwalk().map_err(git)?;
    walk.push(tip).map_err(git)?;
    walk.hide(start).map_err(git)?;
    for id in walk {
        let (tree, new) = joy(id.map_err(git)?)?;
        if new == old {
            continue;
        }
        let diff = repo
            .diff_tree_to_tree(Some(&old_tree), Some(&tree), None)
            .map_err(git)?;
        let path = diff
            .deltas()
            .flat_map(|d| [d.new_file().path_bytes(), d.old_file().path_bytes()])
            .flatten()
            .find(|p| p.len() >= 4 && p[..4].eq_ignore_ascii_case(b".joy"))
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .unwrap_or_else(|| ".joy".to_string());
        return Err(Stop::refused(
            Some(Path::new(&path)),
            "is item state and was changed by a commit of the job branch",
        ));
    }
    Ok(())
}

/// Whether [`take_items`] would refuse the item changes of `joywork`, and why.
/// Nothing is written.
pub fn check_items(
    repo: &Path,
    copy: &Path,
    facts: &CopyFacts,
    rights: &ItemRights,
) -> anyhow::Result<Option<Taken>> {
    let result = ours(repo).and_then(|repo| item_changes(&repo, copy, facts, rights).map(drop));
    match taken(result.map(|()| Taken::Unchanged))? {
        refused @ Taken::Refused { .. } => Ok(Some(refused)),
        _ => Ok(None),
    }
}

fn item_changes<'r>(
    repo: &'r Repository,
    copy: &Path,
    facts: &CopyFacts,
    rights: &ItemRights,
) -> Result<(git2::Commit<'r>, items::Accepted), Stop> {
    let start = repo
        .find_commit(start_of(&facts.items_start)?)
        .map_err(git)?;
    let tree = start.tree().map_err(git)?;
    let joywork = Dir::open(copy)
        .and_then(|dir| dir.dir(OsStr::new(ITEMS)))
        .map_err(|e| unreadable_at(Some(Path::new(ITEMS)), e))?;
    let accepted = items::accept(repo, &joywork, &tree, &facts.base, rights)?;
    Ok((start, accepted))
}

/// Takes the item changes of `joywork` onto the base branch, which `repo` has
/// checked out.
pub fn take_items(
    repo: &Path,
    copy: &Path,
    facts: &CopyFacts,
    rights: &ItemRights,
    author: (&str, &str),
    message: &str,
) -> anyhow::Result<Taken> {
    taken(items_taken(repo, copy, facts, rights, author, message))
}

fn items_taken(
    repo_dir: &Path,
    copy: &Path,
    facts: &CopyFacts,
    rights: &ItemRights,
    author: (&str, &str),
    message: &str,
) -> Result<Taken, Stop> {
    let repo = ours(repo_dir)?;
    let head = repo.head().map_err(git)?;
    if head.shorthand().ok() != Some(facts.base.as_str()) {
        return Err(anyhow::anyhow!("the checkout is not on {}", facts.base).into());
    }
    let (start, accepted) = item_changes(&repo, copy, facts, rights)?;
    if accepted.denied > 0 {
        tracing::info!(
            job = rights.job,
            lines = accepted.denied,
            "log lines about denied commands left out"
        );
    }
    if accepted.files.is_empty() {
        return Ok(Taken::Unchanged);
    }

    let mut index = git2::Index::new().map_err(git)?;
    index.read_tree(&start.tree().map_err(git)?).map_err(git)?;
    for (path, content) in &accepted.files {
        match content {
            None => index.remove(Path::new(path), 0).map_err(git)?,
            Some(content) => {
                let id = repo.blob(content).map_err(git)?;
                index.add(&file_entry(path, id)).map_err(git)?;
            }
        }
    }
    let tree = index
        .write_tree_to(&repo)
        .and_then(|id| repo.find_tree(id))
        .map_err(git)?;
    let who = signature(repo_dir, author)?;
    let commit = repo
        .commit(None, &who, &who, message, &tree, &[&start])
        .map_err(git)?;
    let branch = forge::jobwork_branch(rights.job);
    let mut reference = repo
        .reference(
            &format!("refs/heads/{branch}"),
            commit,
            true,
            "joy-vcs: take item changes",
        )
        .map_err(git)?;
    let landed = forge::land_branch_yaml(repo_dir, &branch, message, author.0, author.1);
    let cleared = reference.delete();
    let tip = landed?;
    cleared.map_err(git)?;
    Ok(Taken::Moved { tip })
}

fn file_entry(path: &str, id: Oid) -> git2::IndexEntry {
    git2::IndexEntry {
        ctime: git2::IndexTime::new(0, 0),
        mtime: git2::IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode: 0o100644,
        uid: 0,
        gid: 0,
        file_size: 0,
        id,
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

/// Makes `joywork` anew from the base branch; returns its start commit.
pub fn renew_items(repo: &Path, copy: &Path, facts: &CopyFacts) -> anyhow::Result<String> {
    let renew = || -> Result<String, Stop> {
        let repo = ours(repo)?;
        let start = tip_here(&repo, &facts.base)
            .ok_or_else(|| anyhow::anyhow!("there is no branch {}", facts.base))?;
        fill(&repo, copy, ITEMS, &facts.base, start)?;
        Ok(start.to_string())
    };
    renew().map_err(Stop::into_error)
}

/// A new repository at `into` from a foreign `.git`: objects through a
/// quarantine, refs as plain text, the address of origin and nothing else of
/// its settings. Its branch is checked out. A ref whose objects are not all
/// there is an error.
pub fn adopt(old_git: &Path, into: &Path) -> anyhow::Result<()> {
    let mut quarantine = into.as_os_str().to_os_string();
    quarantine.push(".quarantine");
    let quarantine = PathBuf::from(quarantine);
    let result = adopted(old_git, into, &quarantine);
    let cleared = remove(&quarantine);
    result.and(cleared).map_err(Stop::into_error)
}

fn adopted(old_git: &Path, into: &Path, quarantine: &Path) -> Result<(), Stop> {
    let old = Dir::open(old_git).map_err(|e| unreadable_at(Some(old_git), e))?;
    let held = Quarantine::new(quarantine)?;
    let mut budget = Budget::new();
    held.take_objects(&old, &mut budget)?;
    let refs = quarantine::all_refs(&old, &mut budget)?;
    let head = quarantine::head_of(&old);
    let repo = init(into, head.as_deref().unwrap_or("main"))?;
    for (name, tip) in &refs {
        held.holds_any(*tip)
            .map_err(|_| anyhow::anyhow!("the objects of {name} are not all there"))?;
    }
    let tips: Vec<Oid> = refs.values().copied().collect();
    send(&held.repo, &repo, &tips, None)?;
    for (name, tip) in &refs {
        repo.reference(name, *tip, false, "joy-vcs: adopt")
            .map_err(git)?;
    }
    if let Some(url) = quarantine::origin_of(&old) {
        repo.remote("origin", &url).map_err(git)?;
    }
    if let Some(head) = head.filter(|h| refs.contains_key(&format!("refs/heads/{h}"))) {
        check_out(&repo, &head, false)?;
    }
    held.close()
}

/// The files of `dir` as a commit on `branch`, links as links; none when
/// nothing differs. What git ignores stays out.
pub fn commit_tree(
    repo: &Path,
    dir: &Path,
    branch: &str,
    author: (&str, &str),
    message: &str,
) -> anyhow::Result<Option<String>> {
    tree_committed(repo, dir, branch, author, message).map_err(Stop::into_error)
}

fn tree_committed(
    repo_dir: &Path,
    dir: &Path,
    branch: &str,
    author: (&str, &str),
    message: &str,
) -> Result<Option<String>, Stop> {
    let repo = ours(repo_dir)?;
    let refname = format!("refs/heads/{branch}");
    let before = repo
        .find_reference(&refname)
        .and_then(|r| r.peel_to_commit())
        .map_err(git)?;
    let old = before.tree().map_err(git)?;
    let files = Dir::open(dir).map_err(|e| unreadable_at(Some(dir), e))?;
    let rules = Quarantine::new(&repo.path().join("joy-rules"))?;
    let tree = Files {
        into: &repo,
        rules: &rules.repo,
        with_joy: true,
        budget: Budget::new(),
    }
    .tree(&files, Path::new(""), Some(&old), 0);
    rules.close()?;
    let tree = tree?.ok_or_else(|| anyhow::anyhow!("the directory gave no tree"))?;
    if tree == old.id() {
        return Ok(None);
    }
    let who = signature(repo_dir, author)?;
    let tree = repo.find_tree(tree).map_err(git)?;
    let commit = repo
        .commit(Some(&refname), &who, &who, message, &tree, &[&before])
        .map_err(git)?;
    Ok(Some(commit.to_string()))
}
