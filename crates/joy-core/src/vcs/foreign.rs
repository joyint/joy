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

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use git2::{Commit, Oid, Repository, Signature, Tree};
use serde::{Deserialize, Serialize};

use super::forge;
use place::{unreadable_at, Budget, Dir};
use quarantine::Quarantine;
use tree::Files;

const CODE: &str = "worktree";
const ITEMS: &str = "joywork";

/// Where below `.joy` of `joywork` a job writes. joy puts a new file beside the
/// old one and renames it, so these are whole directories.
pub const WRITTEN: [&str; 3] = ["items", "jobs", "logs"];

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

/// What came of a take-over, and the paths that were not the job's to change:
/// they are left out. Of very many only the first are named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Took {
    pub taken: Taken,
    pub left_out: Vec<String>,
}

/// Whose item changes are taken: the job's own member, for the job and the
/// items of its scope.
pub struct ItemRights<'a> {
    pub job: &'a str,
    pub member: &'a str,
    pub scope: &'a [String],
}

const NAMED: usize = 100;

#[derive(Default)]
struct LeftOut(Vec<String>);

impl LeftOut {
    fn add(&mut self, path: impl Into<String>) {
        let path = path.into();
        if self.0.len() < NAMED && !self.0.contains(&path) {
            self.0.push(path);
        }
    }

    fn with(self, taken: Taken) -> Took {
        Took {
            taken,
            left_out: self.0,
        }
    }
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

fn taken(result: Result<Took, Stop>) -> anyhow::Result<Took> {
    match result {
        Err(Stop::Refused(path, why)) => Ok(LeftOut::default().with(Taken::Refused {
            path: path.map(|p| p.to_string_lossy().into_owned()),
            why,
        })),
        Err(Stop::Failed(e)) => Err(e),
        Ok(took) => Ok(took),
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

/// A full copy of the repository at `into/name`, as `git clone --no-hardlinks`
/// makes it, with `branch` at `start` checked out.
fn fill(from: &Repository, into: &Path, name: &str, branch: &str, start: Oid) -> Result<(), Stop> {
    let fresh = into.join(format!(".{name}.new"));
    remove(&fresh)?;
    let source = from
        .workdir()
        .and_then(Path::to_str)
        .ok_or_else(|| anyhow::anyhow!("the path of the project is no text"))?;
    let mut later = git2::build::CheckoutBuilder::new();
    later.dry_run();
    let copy = git2::build::RepoBuilder::new()
        .clone_local(git2::build::CloneLocal::NoLinks)
        .with_checkout(later)
        .clone(source, &fresh)
        .map_err(git)?;
    copy.reference(
        &format!("refs/heads/{branch}"),
        start,
        true,
        "joy-vcs: copy",
    )
    .map_err(git)?;
    check_out(&copy, branch)?;
    drop(copy);
    let place = into.join(name);
    remove(&place)?;
    std::fs::rename(&fresh, &place).map_err(anyhow::Error::from)?;
    Ok(())
}

/// The work tree is written as the objects have it: a take-over reads it back
/// without filters.
fn check_out(repo: &Repository, branch: &str) -> Result<(), Stop> {
    let mut how = git2::build::CheckoutBuilder::new();
    how.force().disable_filters(true);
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

/// Sends the commit `tip` with what it needs beyond `have`, and nothing else.
fn send(from: &Repository, into: &Repository, tip: Oid, have: Oid) -> Result<(), Stop> {
    let mut walk = from.revwalk().map_err(git)?;
    let mut pack = from.packbuilder().map_err(git)?;
    walk.push(tip).map_err(git)?;
    walk.hide(have).map_err(git)?;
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

/// Takes the commits and the left-over files of `worktree` onto the branch,
/// without what they change below `.joy`. `quarantine` is a place of our own
/// that is gone afterwards. When `worktree` is no longer what the branch has, it
/// is removed, so the next [`make_copy`] makes it anew.
pub fn take_branch(
    repo: &Path,
    copy: &Path,
    facts: &CopyFacts,
    quarantine: &Path,
    author: (&str, &str),
    message: &str,
) -> anyhow::Result<Took> {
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
) -> Result<Took, Stop> {
    let mut left_out = LeftOut::default();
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
    held.holds(tip)?;
    if tip != start && !held.repo.graph_descendant_of(tip, start).unwrap_or(false) {
        return Err(Stop::refused(
            None,
            "the branch no longer holds the commit it started from",
        ));
    }
    let own = without_joy(&repo, &held.repo, start, tip, &mut left_out)?;
    held.take_excludes(&foreign)?;

    let before = held.repo.find_commit(own).map_err(git)?;
    let old = before.tree().map_err(git)?;
    let mut files = Files {
        into: &held.repo,
        rules: &held.repo,
        budget,
    };
    let tree = files
        .tree(&worktree, Path::new(""), Some(&old), 0)?
        .ok_or_else(|| anyhow::anyhow!("the working tree gave no tree"))?;
    items::left_over(
        &held.repo,
        &worktree,
        &old,
        &mut files.budget,
        &mut left_out,
    )?;
    let left_over = tree != old.id();
    let new = if left_over {
        let who = signature(repo_dir, author)?;
        let tree = held.repo.find_tree(tree).map_err(git)?;
        held.repo
            .commit(None, &who, &who, message, &tree, &[&before])
            .map_err(git)?
    } else {
        own
    };

    if repo.refname_to_id(&refname).ok() != Some(start) {
        return Err(Stop::refused(
            None,
            "the branch moved in the project while the round ran",
        ));
    }
    let taken = if new == start {
        Taken::Unchanged
    } else {
        send(&held.repo, &repo, new, start)?;
        repo.reference_matching(&refname, new, true, start, "joy-vcs: take a copy")
            .map_err(git)?;
        Taken::Moved {
            tip: new.to_string(),
        }
    };
    if new != tip || !left_out.0.is_empty() {
        copy.remove(OsStr::new(CODE))?;
    }
    Ok(left_out.with(taken))
}

/// `tip` with no change of its new commits below `.joy`, in any spelling: each
/// has the `.joy` of a commit it follows. A commit without such a change stays
/// what it is.
fn without_joy(
    project: &Repository,
    held: &Repository,
    start: Oid,
    tip: Oid,
    left_out: &mut LeftOut,
) -> Result<Oid, Stop> {
    let first = held
        .find_commit(start)
        .and_then(|c| c.tree())
        .map_err(git)?;
    let mut walk = held.revwalk().map_err(git)?;
    walk.set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::REVERSE)
        .map_err(git)?;
    walk.push(tip).map_err(git)?;
    walk.hide(start).map_err(git)?;
    let mut became: BTreeMap<Oid, Oid> = BTreeMap::new();
    for id in walk {
        let id = id.map_err(git)?;
        if project.find_commit(id).is_ok() {
            continue;
        }
        let commit = held.find_commit(id).map_err(git)?;
        let parents = commit
            .parent_ids()
            .map(|parent| held.find_commit(*became.get(&parent).unwrap_or(&parent)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(git)?;
        let mut before = parents
            .iter()
            .map(Commit::tree)
            .collect::<Result<Vec<_>, _>>()
            .map_err(git)?;
        if before.is_empty() {
            before.push(first.clone());
        }
        let mut tree = commit.tree().map_err(git)?;
        let own = before.iter().all(|b| joy_of(b) != joy_of(&tree));
        if own {
            changed_joy(held, &before[0], &tree, left_out)?;
            tree = with_joy_of(held, &tree, &before[0])?;
            if parents.len() == 1 && tree.id() == before[0].id() {
                became.insert(id, parents[0].id());
                continue;
            }
        } else if commit.parent_ids().eq(parents.iter().map(Commit::id)) {
            continue;
        }
        let message = String::from_utf8_lossy(commit.message_raw_bytes()).into_owned();
        let parents: Vec<&Commit> = parents.iter().collect();
        let (author, committer) = (commit.author(), commit.committer());
        let new = held
            .commit(None, &author, &committer, &message, &tree, &parents)
            .map_err(git)?;
        became.insert(id, new);
    }
    Ok(*became.get(&tip).unwrap_or(&tip))
}

fn is_joy(name: &[u8]) -> bool {
    name.eq_ignore_ascii_case(b".joy")
}

fn joy_of(tree: &Tree<'_>) -> Vec<(Vec<u8>, Oid, i32)> {
    tree.iter()
        .filter(|e| is_joy(e.name_bytes()))
        .map(|e| (e.name_bytes().to_vec(), e.id(), e.filemode_raw()))
        .collect()
}

fn with_joy_of<'r>(
    repo: &'r Repository,
    tree: &Tree<'_>,
    other: &Tree<'_>,
) -> Result<Tree<'r>, Stop> {
    let mut builder = repo.treebuilder(Some(tree)).map_err(git)?;
    for (name, _, _) in joy_of(tree) {
        builder.remove(OsStr::from_bytes(&name)).map_err(git)?;
    }
    for (name, id, mode) in joy_of(other) {
        builder
            .insert(OsStr::from_bytes(&name), id, mode)
            .map_err(git)?;
    }
    let id = builder.write().map_err(git)?;
    repo.find_tree(id).map_err(git)
}

fn changed_joy(
    repo: &Repository,
    old: &Tree<'_>,
    new: &Tree<'_>,
    left_out: &mut LeftOut,
) -> Result<(), Stop> {
    let diff = repo
        .diff_tree_to_tree(Some(old), Some(new), None)
        .map_err(git)?;
    for delta in diff.deltas() {
        let path = delta.new_file().path_bytes();
        let Some(path) = path.or(delta.old_file().path_bytes()) else {
            continue;
        };
        if is_joy(path.split(|b| *b == b'/').next().unwrap_or_default()) {
            left_out.add(String::from_utf8_lossy(path));
        }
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
    match taken(result.map(|()| LeftOut::default().with(Taken::Unchanged)))?.taken {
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
    let joy = Dir::open(copy)
        .map_err(|e| unreadable_at(None, e))?
        .dir(OsStr::new(ITEMS))
        .and_then(|joywork| joywork.dir(OsStr::new(".joy")));
    let accepted = match joy {
        Ok(joy) => items::accept(repo, &joy, &tree, &facts.base, rights)?,
        Err(_) => items::Accepted::nothing_of(&format!("{ITEMS}/.joy")),
    };
    Ok((start, accepted))
}

/// Takes the item changes of `joywork` that are the job's onto the base branch,
/// which `repo` has checked out.
pub fn take_items(
    repo: &Path,
    copy: &Path,
    facts: &CopyFacts,
    rights: &ItemRights,
    author: (&str, &str),
    message: &str,
) -> anyhow::Result<Took> {
    taken(items_taken(repo, copy, facts, rights, author, message))
}

fn items_taken(
    repo_dir: &Path,
    copy: &Path,
    facts: &CopyFacts,
    rights: &ItemRights,
    author: (&str, &str),
    message: &str,
) -> Result<Took, Stop> {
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
        return Ok(accepted.left_out.with(Taken::Unchanged));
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
    Ok(accepted.left_out.with(Taken::Moved { tip }))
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
