// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Repository maintenance without the git binary.
//!
//! libgit2 runs no auto gc after its own commits, so a store only grows. What
//! it needs is a pack AND a sweep.
//!
//! - **Trigger.** Per canonical checkout: a loose object estimate (one fanout
//!   directory times 256, as git does), a wall clock floor per object store,
//!   git's threshold of 6700 loose objects, and maintenance's own per store
//!   gate. Every path comes off the repository's COMMON directory, because
//!   linked worktrees share one object store.
//! - **Keep set.** The closure of every reference, `HEAD` and the other pseudo
//!   refs, the reflogs, the index entries and every linked worktree's `HEAD`
//!   and index. git2 has no reachability query, so it is walked explicitly.
//! - **Pack.** The loose members of the keep set go into one new pack under
//!   `objects/pack`, then the odb is refreshed. The indexer publishes the
//!   `.idx` before renaming the `.pack`; git and libgit2 tolerate that window
//!   because the pack backend enumerates `.idx` files.
//! - **Sweep.** Class A: a loose object now in the pack joy just wrote goes at
//!   any age. Class B: a loose object outside the keep set goes only when its
//!   mtime is older than the grace window.
//! - **Never a pack.** No pack is deleted, not even one joy wrote: libgit2
//!   reopens a pack by name after its mwindow LRU closed the descriptor, so a
//!   pack removed under a live odb is a hard read error.
//!
//! Safety beside another git or libgit2 process: a loose read is stat, open,
//! one full read, close (no lasting handle, no mmap), and a read that loses the
//! race gets `GIT_ENOTFOUND`, which `git_odb_read` retries after
//! `git_odb_refresh` (only the pack backend has one), so the retry finds joy's
//! pack. A concurrent write is equally safe: libgit2 freshens an existing
//! object with `utimes`, falling back to the pack backend's freshen. So the
//! sweep skips an object it cannot freshen itself: without a working `utimes`
//! no other process can protect it either.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use git2::{ObjectType, Oid, Repository};

use crate::error::JoyError;

/// git's own `gc.auto` threshold: below this many loose objects there is
/// nothing worth doing.
pub const LOOSE_OBJECT_THRESHOLD: usize = 6700;

/// The fanout directory the estimate samples. git samples `objects/17`
/// and multiplies by 256; joy samples the same one so the two agree on
/// the same store.
const FANOUT_SAMPLE: &str = "17";

/// The least time between two runs per checkout.
pub const MIN_INTERVAL: Duration = Duration::from_secs(600);

/// git's own `gc.pruneExpire`: the grace window for a checkout joy does
/// not own, where another git may be writing objects joy cannot see.
pub const GRACE_FOREIGN_CHECKOUT: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// The grace window for a store joy alone writes (the platform's project
/// clones, a desktop only store). Never `now`, on any host.
pub const GRACE_OWNED_STORE: Duration = Duration::from_secs(24 * 60 * 60);

/// How long the keep set walk may take before the run is abandoned. The walk is
/// synchronous on a chat write and costs about 15 us per object; one second is
/// the ceiling joy spends on somebody else's checkout.
pub const KEEP_SET_BUDGET: Duration = Duration::from_secs(1);

/// Walk steps (a reference, a reflog, an object) always taken whatever the
/// clock says: the budget is for a store too big to walk, and a clock alone
/// cannot tell one from a stalling machine. About a quarter second at 15 us per
/// object.
const KEEP_SET_FLOOR: usize = 16_384;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// A loose object outside the keep set is removed only when it is at
    /// least this old (14 days in a checkout joy does not own,
    /// 24 hours in a store joy alone writes).
    pub grace: Duration,
    /// The estimated loose object count a run needs to see.
    pub loose_threshold: usize,
    /// The least time between two runs on one object store.
    pub min_interval: Duration,
    /// How long the keep set walk may take. A run that exhausts it does
    /// NOTHING: a partial keep set would make the sweep delete reachable
    /// objects. Up to [`KEEP_SET_FLOOR`] steps are always walked to the end;
    /// zero allows no walk.
    pub keep_set_budget: Duration,
}

impl Options {
    /// A checkout joy shares with a person and their own git: git's own
    /// 14 day grace window.
    pub fn foreign_checkout() -> Self {
        Self {
            grace: GRACE_FOREIGN_CHECKOUT,
            loose_threshold: LOOSE_OBJECT_THRESHOLD,
            min_interval: MIN_INTERVAL,
            keep_set_budget: KEEP_SET_BUDGET,
        }
    }

    /// A store joy alone writes (the platform's project clone, a desktop only
    /// store): 24 hours, which still covers a job container writing into the
    /// same object store. No caller selects it yet, so every store runs on the
    /// 14 day window, which only delays the sweep.
    pub fn owned_store() -> Self {
        Self {
            grace: GRACE_OWNED_STORE,
            ..Self::foreign_checkout()
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Self::foreign_checkout()
    }
}

/// What one run did, in numbers a host or a test can assert on.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub loose_seen: usize,
    pub keep_set: usize,
    pub packed: usize,
    /// Class A: loose copies of objects now in joy's pack, removed.
    pub removed_packed: usize,
    /// Class B: loose objects outside the keep set, older than the grace
    /// window, removed.
    pub removed_unreferenced: usize,
    /// Class B candidates left alone because they are younger than the
    /// grace window.
    pub kept_young: usize,
    /// Skipped: the mtime lies in the future (a clock skewed mount), so
    /// the age cannot be judged.
    pub skipped_future_mtime: usize,
    /// Skipped: `utimes` on the object is refused, so another process
    /// cannot freshen it either and its protection is gone.
    pub skipped_unfreshenable: usize,
    /// Left for the next run: another process holds the file open. On Windows
    /// the raw OS error 32 (ERROR_SHARING_VIOLATION) or 5
    /// (ERROR_ACCESS_DENIED); elsewhere `EBUSY`.
    pub skipped_in_use: usize,
    /// The unlink failed for a reason that is NOT another process
    /// holding the file. Counted apart from [`Outcome::skipped_in_use`]
    /// so that counter can answer the question it exists for.
    pub skipped_unlink_failed: usize,
    /// A keep set object the pack builder refused (damaged loose object, or
    /// removed by another process after the walk). It is skipped and counted,
    /// never packed and never treated as class A: its loose copy is the only
    /// copy.
    pub skipped_unpackable: usize,
    /// The keep set walk ran out of budget or met a reference, reflog or index
    /// it could not read, so the run did nothing: a partial keep set would
    /// remove reachable objects.
    pub abandoned_keep_set_budget: bool,
    /// `core.logAllRefUpdates=always` is set, so every ref update grows a
    /// reflog, the keep set grows with it and the sweep reclaims little
    /// or nothing. Reported once per checkout and process.
    pub log_all_ref_updates_always: bool,
}

/// Run maintenance when this object store is due: the loose estimate is over
/// the threshold, the wall clock floor has passed, and no other thread is
/// maintaining this store.
///
/// The gate is maintenance's own, not [`crate::vcs::forge::checkout_gate`]: the
/// chat transport holds that gate across the whole chat write, which calls
/// maintenance, and a std `Mutex` is not reentrant, so a `try_lock` would
/// answer `WouldBlock` on every desktop write and a `lock` would deadlock.
/// Maintenance moves no ref, so it does not need it.
///
/// The gate serialises runs of this process only. Two `joy chat send` processes
/// can overlap on one store, since the on disk stamp is read before the gate;
/// that is benign: both walk the same keep set, class A only unlinks objects
/// the process just wrote into its own pack, class B only objects outside the
/// shared keep set, and no pack is removed.
///
/// Best effort: a store somebody else is maintaining is left to them, and the
/// next write tries again.
pub fn maintain_if_due(repo: &Repository, opts: &Options) -> Result<Option<Outcome>, JoyError> {
    let store = store_key(repo);
    if estimate_loose_objects(repo.commondir()) < opts.loose_threshold {
        return Ok(None);
    }
    if !due(&store, opts.min_interval) {
        return Ok(None);
    }
    let gate = maintenance_gate(&store);
    let _guard = match gate.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
    };
    mark_run(&store);
    maintain(repo, opts).map(Some)
}

/// Pack and sweep this repository now, whatever the trigger says. The
/// caller owns the gate; [`maintain_if_due`] is the ordinary door.
pub fn maintain(repo: &Repository, opts: &Options) -> Result<Outcome, JoyError> {
    // The COMMON directory, never `repo.path()`: in a linked worktree that is
    // `.git/worktrees/<name>` with no `objects` directory, so the estimate
    // answers 0, the sweep finds nothing and `discard_loose_object` reports a
    // success it did not perform.
    let common = repo.commondir().to_path_buf();
    let mut outcome = Outcome {
        log_all_ref_updates_always: logs_every_ref_update(repo),
        ..Outcome::default()
    };
    if outcome.log_all_ref_updates_always {
        // Said to the person, not only to a log the CLI has no
        // subscriber for; the returned bool is for the test that pins
        // the "once" half.
        let _said = report_log_all_ref_updates_once(&common);
    }

    let Some(keep) = keep_set(repo, opts.keep_set_budget) else {
        // Out of budget, or a source could not be read: nothing is packed and
        // NOTHING is swept, because the sweep would read a partial keep set as
        // "unreachable".
        outcome.abandoned_keep_set_budget = true;
        return Ok(outcome);
    };
    outcome.keep_set = keep.len();
    let loose = loose_objects(&common);
    outcome.loose_seen = loose.len();

    let pack = pack_loose_keep_set(repo, &keep, &loose)?;
    outcome.packed = pack.oids.len();
    outcome.skipped_unpackable = pack.unpackable;

    let now = SystemTime::now();
    let mut probe = FreshenProbe::default();
    for object in &loose {
        // Class A: the object is in the pack joy just wrote, so every
        // reader finds it there. Age does not matter.
        if pack.landed && pack.oids.contains(&object.oid) {
            match unlink_best_effort(&object.path) {
                Unlink::Gone => outcome.removed_packed += 1,
                Unlink::InUse => outcome.skipped_in_use += 1,
                Unlink::Failed => outcome.skipped_unlink_failed += 1,
            }
            continue;
        }
        if keep.contains(&object.oid) {
            continue;
        }
        // Class B: outside the keep set, so only the grace window
        // protects it.
        let Ok(mtime) = fs::metadata(&object.path).and_then(|m| m.modified()) else {
            // It vanished, or the filesystem has no mtime to judge by.
            continue;
        };
        let Ok(age) = now.duration_since(mtime) else {
            // A clock skewed mount: the object claims to be from the
            // future and no age statement is possible. Skip, never guess.
            outcome.skipped_future_mtime += 1;
            continue;
        };
        if age < opts.grace {
            outcome.kept_young += 1;
            continue;
        }
        if !probe.can_freshen(&object.path) {
            // libgit2 protects an object it is about to reuse with
            // `utimes`. Where that is refused, another process has no way
            // to protect this object, so joy does not remove it.
            outcome.skipped_unfreshenable += 1;
            continue;
        }
        match unlink_best_effort(&object.path) {
            Unlink::Gone => outcome.removed_unreferenced += 1,
            Unlink::InUse => outcome.skipped_in_use += 1,
            Unlink::Failed => outcome.skipped_unlink_failed += 1,
        }
    }
    Ok(outcome)
}

/// Take a loose object back out of the store, best effort. The one caller is a
/// lost compare and swap: a commit written for a ref move that did not happen.
/// Only the loose file is unlinked, never a packed object. This bypasses the
/// keep set and grace window, so the caller may name only an object THIS
/// attempt created and the live history does not reach (see
/// `chat_ref::commit_root`).
pub fn discard_loose_object(repo: &Repository, oid: Oid) -> bool {
    let path = loose_path(repo.commondir(), oid);
    if !path.exists() {
        return true;
    }
    matches!(unlink_best_effort(&path), Unlink::Gone)
}

/// git's cheap estimate: count one fanout directory (one 256th of a uniformly
/// distributed store) and multiply by 256. `store_dir` is the directory that
/// HOLDS `objects`, the common directory: a linked worktree's git directory has
/// no object store.
pub fn estimate_loose_objects(store_dir: &Path) -> usize {
    let sample = store_dir.join("objects").join(FANOUT_SAMPLE);
    let Ok(entries) = fs::read_dir(&sample) else {
        return 0;
    };
    entries.filter(|e| e.is_ok()).count().saturating_mul(256)
}

/// When each object store last ran maintenance in this process. Per canonical
/// store, never a process global counter.
static LAST_RUN: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);

/// One maintenance gate per object store, created lazily and never dropped.
/// Keyed exactly like [`LAST_RUN`], so the floor and the gate agree about which
/// store they mean.
static MAINTENANCE_GATES: Mutex<Option<HashMap<PathBuf, std::sync::Arc<Mutex<()>>>>> =
    Mutex::new(None);

fn maintenance_gate(store: &Path) -> std::sync::Arc<Mutex<()>> {
    MAINTENANCE_GATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .entry(store.to_path_buf())
        .or_default()
        .clone()
}

/// The key an object store is known by, for the floor and the gate: the common
/// directory, canonicalised, so handles reached through different paths
/// (symlinked home, bind mount) are one store, and all linked worktrees share
/// it.
fn store_key(repo: &Repository) -> PathBuf {
    let common = repo.commondir();
    common
        .canonicalize()
        .unwrap_or_else(|_| common.to_path_buf())
}

/// The floor is per STORE and a CLI command is one process per write, so an
/// in-process map alone would be no floor. The stamp is a file inside the git
/// directory read by its mtime; where it cannot be written (read only or
/// foreign owned `.git`) the in-process map still holds. It is the one piece of
/// state joy leaves in a checkout it does not own.
fn stamp_path(store: &Path) -> PathBuf {
    store.join("joy").join("maintenance-stamp")
}

fn due(store: &Path, min_interval: Duration) -> bool {
    {
        let guard = LAST_RUN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = guard.as_ref().and_then(|m| m.get(store)) {
            if last.elapsed() < min_interval {
                return false;
            }
        }
    }
    let Ok(stamped) = fs::metadata(stamp_path(store)).and_then(|m| m.modified()) else {
        // No stamp yet, or a filesystem with no mtime to read: this
        // checkout has nothing that says it ran recently.
        return true;
    };
    match SystemTime::now().duration_since(stamped) {
        Ok(age) => age >= min_interval,
        // A stamp from the future is a skewed clock, and running on every
        // write until the clock catches up is the worse of the two
        // mistakes.
        Err(_) => false,
    }
}

fn mark_run(store: &Path) {
    {
        let mut guard = LAST_RUN.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get_or_insert_with(HashMap::new)
            .insert(store.to_path_buf(), Instant::now());
    }
    let stamp = stamp_path(store);
    if let Some(parent) = stamp.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&stamp, b"");
    // filetime, not std::fs::set_times: std has it only from Rust 1.99 and joy
    // still builds on older toolchains; filetime deprecates it there.
    #[allow(deprecated)]
    let _ = filetime::set_file_mtime(&stamp, filetime::FileTime::now());
}

/// The pseudo refs git itself keeps reachable beside `refs/*`. A rebase,
/// a merge or a cherry-pick in flight names its objects only here.
const PSEUDO_REFS: &[&str] = &[
    "HEAD",
    "ORIG_HEAD",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "REBASE_HEAD",
    "FETCH_HEAD",
];

/// The closure of everything git calls reachable: every reference, the pseudo
/// refs, every reflog entry of every reference and of `HEAD`, the index, and
/// the same two per linked worktree. All reflogs are read, because stash
/// entries below the top exist only as reflog entries of `refs/stash`.
/// `refs/joy/chats` has no reflog (libgit2 logs only `refs/heads/*`,
/// `refs/remotes/*`, `refs/notes/*` and `HEAD`), so lost chat commits are
/// pinned by nothing.
///
/// `None` means the walk ran out of `budget` or a source exists and cannot be
/// read; the caller must do nothing: an incomplete keep set is not a keep set.
/// A source that is not there contributes nothing.
fn keep_set(repo: &Repository, budget: Duration) -> Option<HashSet<Oid>> {
    let mut budget = Budget::new(budget)?;
    let mut tips: Vec<Oid> = Vec::new();
    let mut reflogs: Vec<String> = PSEUDO_REFS.iter().map(|name| (*name).to_string()).collect();

    let refs = repo.references().ok()?;
    for reference in refs {
        // The budget covers the PROLOGUE too: enumerating references and
        // opening a reflog each is one file open per ref, which on a checkout
        // with tens of thousands of refs would use a chat write's whole latency
        // before the walk starts.
        if budget.spent() {
            return None;
        }
        let reference = reference.ok()?;
        if let Some(oid) = reference.target() {
            tips.push(oid);
        } else if let Ok(resolved) = reference.resolve() {
            if let Some(oid) = resolved.target() {
                tips.push(oid);
            }
        }
        if let Ok(name) = reference.name() {
            reflogs.push(name.to_string());
        }
    }

    for name in &reflogs {
        if budget.spent() {
            return None;
        }
        let Ok(reflog) = repo.reflog(name) else {
            if reflog_exists(repo, name) {
                return None;
            }
            continue;
        };
        for entry in reflog.iter() {
            tips.push(entry.id_old());
            tips.push(entry.id_new());
        }
    }

    // This worktree's own git directory (a linked worktree keeps its HEAD,
    // index and pseudo refs there) AND the common one. In an ordinary checkout
    // both are the same path; duplicate ids cost nothing in a set.
    let git_dir = repo.path().to_path_buf();
    let common = repo.commondir().to_path_buf();
    if !loose_refs_readable(repo, &common, &mut budget)
        || (common != git_dir && !loose_refs_readable(repo, &git_dir, &mut budget))
    {
        return None;
    }
    for name in PSEUDO_REFS {
        tips.extend(oids_in_pseudo_ref(&git_dir.join(name))?);
        if common != git_dir {
            tips.extend(oids_in_pseudo_ref(&common.join(name))?);
        }
    }
    tips.extend(index_oids(&repo.index().ok()?));
    if common != git_dir {
        tips.extend(index_oids(&git2::Index::open(&common.join("index")).ok()?));
    }

    // Linked worktrees keep their own HEAD, their own index and their own
    // pseudo refs under .git/worktrees/<name>/, which lives in the COMMON
    // directory. A detached HEAD there names a commit no reference does.
    match fs::read_dir(common.join("worktrees")) {
        Ok(worktrees) => {
            for dir in worktrees {
                if budget.spent() {
                    return None;
                }
                let dir = dir.ok()?.path();
                for name in PSEUDO_REFS {
                    tips.extend(oids_in_pseudo_ref(&dir.join(name))?);
                }
                tips.extend(index_oids(&git2::Index::open(&dir.join("index")).ok()?));
            }
        }
        Err(e) if is_absent(&e) => {}
        Err(_) => return None,
    }

    closure(repo, tips, &mut budget)
}

fn index_oids(index: &git2::Index) -> Vec<Oid> {
    index.iter().map(|entry| entry.id).collect()
}

/// Whether an error says "there is nothing here", which is an ordinary
/// state of a repository, and not "this cannot be read".
fn is_absent(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// Whether every loose reference file below `dir`/refs can be read. libgit2's
/// iterator silently drops a loose reference it cannot parse and answers the
/// older packed value, so only lookup by name shows damage. Files that are no
/// git reference (`.lock`, disallowed names) are left out; a vanished one is no
/// damage.
fn loose_refs_readable(repo: &Repository, dir: &Path, budget: &mut Budget) -> bool {
    let mut dirs = vec![(dir.join("refs"), "refs".to_string())];
    while let Some((path, prefix)) = dirs.pop() {
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(e) if is_absent(&e) => continue,
            Err(_) => return false,
        };
        for entry in entries {
            if budget.spent() {
                return false;
            }
            let Ok(entry) = entry else {
                return false;
            };
            let Ok(file_name) = entry.file_name().into_string() else {
                continue;
            };
            let name = format!("{prefix}/{file_name}");
            if file_name.ends_with(".lock") || !git2::Reference::is_valid_name(&name) {
                continue;
            }
            if entry.path().is_dir() {
                dirs.push((entry.path(), name));
                continue;
            }
            if let Err(e) = repo.find_reference(&name) {
                if e.code() != git2::ErrorCode::NotFound {
                    return false;
                }
            }
        }
    }
    true
}

/// Whether the reflog libgit2 failed to read exists. libgit2 creates a missing
/// reflog while reading, so a reference without one answers with whatever that
/// creation hit (read only store, a stale log in the way); only an existing log
/// is a read failure.
fn reflog_exists(repo: &Repository, name: &str) -> bool {
    // libgit2's own rule: only `HEAD` logs per worktree.
    let dir = if name == "HEAD" {
        repo.path()
    } else {
        repo.commondir()
    };
    match fs::metadata(dir.join("logs").join(name)) {
        Ok(meta) => meta.is_file(),
        Err(e) => !is_absent(&e),
    }
}

/// Every object id named in a pseudo ref file: `ref: <name>` is covered by the
/// reference walk; `HEAD` and friends may hold a raw id, `FETCH_HEAD` one id
/// per line next to branch names in any encoding. `None` when the file exists
/// and cannot be read.
fn oids_in_pseudo_ref(path: &Path) -> Option<Vec<Oid>> {
    let text = match fs::read(path) {
        Ok(text) => text,
        Err(e) if is_absent(&e) => return Some(Vec::new()),
        Err(_) => return None,
    };
    Some(
        String::from_utf8_lossy(&text)
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .filter_map(|word| Oid::from_str(word).ok())
            .collect(),
    )
}

/// What one keep set walk may cost: [`KEEP_SET_FLOOR`] steps in any case,
/// and beyond them the time it was given.
struct Budget {
    /// `None` when the time cannot be expressed as an instant: no limit.
    deadline: Option<Instant>,
    steps: usize,
}

impl Budget {
    /// `None` when the caller allows no walk at all.
    fn new(time: Duration) -> Option<Self> {
        (!time.is_zero()).then(|| Self {
            deadline: Instant::now().checked_add(time),
            steps: 0,
        })
    }

    /// Count one step; true when the walk has to be given up. One clock
    /// read per 256 steps: the walk itself is file opens, so the check has
    /// to cost nothing next to them.
    fn spent(&mut self) -> bool {
        self.steps += 1;
        self.steps > KEEP_SET_FLOOR
            && self.steps.is_multiple_of(256)
            && self.deadline.is_some_and(|end| Instant::now() >= end)
    }
}

/// Walk commits, parents, trees and tag targets from the tips. git2 has no
/// reachability query, so it is explicit. A missing or unreadable object is
/// skipped: maintenance never fails a write over a damaged store. Bounded by
/// `budget` (synchronous on a chat write, about 15 us per object); running out
/// answers `None`, never a partial set, because a half keep set deletes live
/// objects.
fn closure(repo: &Repository, tips: Vec<Oid>, budget: &mut Budget) -> Option<HashSet<Oid>> {
    let odb = repo.odb().ok()?;
    let mut seen: HashSet<Oid> = HashSet::new();
    let mut stack = tips;
    while let Some(oid) = stack.pop() {
        if budget.spent() {
            return None;
        }
        if oid.is_zero() || !seen.insert(oid) {
            continue;
        }
        let Ok((_, kind)) = odb.read_header(oid) else {
            continue;
        };
        match kind {
            ObjectType::Commit => {
                if let Ok(commit) = repo.find_commit(oid) {
                    stack.push(commit.tree_id());
                    stack.extend(commit.parent_ids());
                }
            }
            ObjectType::Tree => {
                if let Ok(tree) = repo.find_tree(oid) {
                    stack.extend(tree.iter().map(|entry| entry.id()));
                }
            }
            ObjectType::Tag => {
                if let Ok(tag) = repo.find_tag(oid) {
                    stack.push(tag.target_id());
                }
            }
            ObjectType::Blob | ObjectType::Any => {}
        }
    }
    Some(seen)
}

/// Write the loose members of the keep set into one new pack and refresh the
/// odb. Returns the ids that went in and whether the pack landed on disk.
/// Members are inserted one by one because `insert_commit` and
/// `insert_recursive` recurse into the tree: one loose commit in a large
/// checkout would copy the whole packed snapshot into a second pack on every
/// run. A pack need not be closed under reachability.
fn pack_loose_keep_set(
    repo: &Repository,
    keep: &HashSet<Oid>,
    loose: &[LooseObject],
) -> Result<Packed, JoyError> {
    let candidates: Vec<Oid> = loose
        .iter()
        .map(|object| object.oid)
        .filter(|oid| keep.contains(oid))
        .collect();
    if candidates.is_empty() {
        return Ok(Packed::default());
    }
    // The common directory again: `.git/worktrees/<name>/objects/pack`
    // is a directory no odb ever reads.
    let pack_dir = repo.commondir().join("objects").join("pack");
    let before = pack_files(&pack_dir);

    let mut builder = repo.packbuilder().map_err(git)?;
    let mut packed: HashSet<Oid> = HashSet::new();
    let mut unpackable = 0usize;
    for oid in candidates {
        // One damaged loose object must not end maintenance for this store for
        // ever. The closure keeps an oid whose header it could not read (so the
        // sweep leaves it alone), and the builder refuses exactly that object;
        // aborting would make `maintain` answer `Err` on every run into a
        // caller that swallows it.
        if builder.insert_object(oid, None).is_ok() {
            packed.insert(oid);
        } else {
            unpackable += 1;
        }
    }
    if packed.is_empty() {
        // Nothing went in, so nothing may be treated as packed. There is
        // no pack to write either.
        return Ok(Packed {
            unpackable,
            ..Packed::default()
        });
    }
    builder.write(&pack_dir, 0).map_err(git)?;
    // The new pack is only usable once the odb knows it. This refreshes joy's
    // own odb; any other live odb refreshes itself on the first loose read that
    // misses (`git_odb_read` retries after `git_odb_refresh`, which the pack
    // backend has).
    repo.odb().map_err(git)?.refresh().map_err(git)?;

    // The indexer names a pack after the hash of its content, so the
    // builder can say which file it just wrote; where it says nothing,
    // "a pack file appeared" is the same statement.
    let landed = match builder.name().ok().flatten() {
        Some(name) => pack_dir.join(format!("pack-{name}.pack")).is_file(),
        None => pack_files(&pack_dir).difference(&before).count() > 0,
    };
    Ok(Packed {
        oids: packed,
        landed,
        unpackable,
    })
}

/// What step 2 produced: the objects that really went into the new pack
/// (never the ones that were merely offered to it), whether the pack
/// landed on disk, and how many keep set objects the builder refused.
#[derive(Default)]
struct Packed {
    oids: HashSet<Oid>,
    landed: bool,
    unpackable: usize,
}

fn pack_files(pack_dir: &Path) -> HashSet<PathBuf> {
    let Ok(entries) = fs::read_dir(pack_dir) else {
        return HashSet::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "pack"))
        .collect()
}

struct LooseObject {
    oid: Oid,
    path: PathBuf,
}

/// Every loose object in `objects/xx/yyy…`, read from the fanout directories
/// directly (`Odb::foreach` mixes loose and packed ids and has no path). The
/// name filter leaves alone anything that is not a fanout directory
/// (`objects/pack`, `objects/info`, `incoming-*`) or an object file
/// (`tmp_obj_*`).
fn loose_objects(store_dir: &Path) -> Vec<LooseObject> {
    let objects = store_dir.join("objects");
    let Ok(fanouts) = fs::read_dir(&objects) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for fanout in fanouts.flatten() {
        let Some(prefix) = fanout.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if prefix.len() != 2 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(fanout.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let Some(rest) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            // The LENGTH matters: `Oid::from_str` accepts 1 to 40 hex
            // characters and zero fills the rest, so a stray `objects/ab/cd`
            // would become `abcd000...0`, in no keep set, and be swept. A sha1
            // object name is the other 38 digits; another hash parses as no id
            // and is left alone.
            if rest.len() != 38 || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let Ok(oid) = Oid::from_str(&format!("{prefix}{rest}")) else {
                continue;
            };
            found.push(LooseObject {
                oid,
                path: entry.path(),
            });
        }
    }
    found
}

fn loose_path(store_dir: &Path, oid: Oid) -> PathBuf {
    let hex = oid.to_string();
    let (prefix, rest) = hex.split_at(2);
    store_dir.join("objects").join(prefix).join(rest)
}

/// Whether an object could be freshened, asked WITHOUT touching an object.
/// libgit2 protects an object it reuses by setting its mtime
/// (`git_odb__freshen` calls `p_utimes`), and the sweep skips where that cannot
/// succeed, since then no other process can protect it either. Writing back the
/// mtime joy just read is forbidden: a freshen between stat and probe would be
/// erased, and joy would delete the object it protected.
///
/// So the probe uses a scratch file in the same fanout directory, removed
/// again. It answers the mount question (read only mount, unwritable directory,
/// filesystem refusing `utimes`) and, by the scratch file's owner, the
/// ownership question: a loose object owned by someone else cannot be
/// `utimes`ed by joy. One probe per fanout directory, at most 256 per run.
///
/// Cost: where an agent's own `git commit` writes into the same store as
/// another uid (the platform's job container), its objects stay
/// `skipped_unfreshenable` and class B never collects them until a sweep as the
/// owning uid. The chat store drops the `Outcome`, so nobody reads that
/// counter.
#[derive(Default)]
struct FreshenProbe {
    dirs: HashMap<PathBuf, Option<Owner>>,
}

impl FreshenProbe {
    fn can_freshen(&mut self, object: &Path) -> bool {
        let Some(dir) = object.parent() else {
            return false;
        };
        let probed = match self.dirs.get(dir) {
            Some(probed) => *probed,
            None => {
                let probed = probe_directory(dir);
                self.dirs.insert(dir.to_path_buf(), probed);
                probed
            }
        };
        let Some(owner) = probed else {
            return false;
        };
        same_owner(object, owner)
    }
}

/// The owner a `utimes` needs to match. On unix the effective uid, read
/// off a file joy just created rather than asked of libc; elsewhere
/// there is no cheap equivalent and the directory probe stands alone.
#[cfg(unix)]
type Owner = u32;
#[cfg(not(unix))]
type Owner = ();

/// Create one scratch file, set its mtime, read its owner back, remove
/// it. The name is not 38 hex digits, so neither joy's own sweep nor git
/// mistakes it for an object.
fn probe_directory(dir: &Path) -> Option<Owner> {
    let scratch = dir.join(format!("tmp_joy_freshen_probe_{}", std::process::id()));
    if fs::write(&scratch, b"").is_err() {
        return None;
    }
    // see mark_run(): filetime stays until std::fs::set_times is in every toolchain
    #[allow(deprecated)]
    let settable = filetime::set_file_mtime(&scratch, filetime::FileTime::now()).is_ok();
    let owner = owner_of(&scratch);
    let _ = fs::remove_file(&scratch);
    if settable {
        owner
    } else {
        None
    }
}

#[cfg(unix)]
fn owner_of(path: &Path) -> Option<Owner> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok().map(|m| m.uid())
}

#[cfg(not(unix))]
fn owner_of(_path: &Path) -> Option<Owner> {
    Some(())
}

#[cfg(unix)]
fn same_owner(path: &Path, owner: Owner) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path)
        .map(|m| m.uid() == owner)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn same_owner(_path: &Path, _owner: Owner) -> bool {
    true
}

enum Unlink {
    Gone,
    /// Another process holds it open; leave it, next run.
    InUse,
    /// The unlink failed for a reason other than another process holding the
    /// file.
    Failed,
}

#[cfg(windows)]
const ERROR_SHARING_VIOLATION: i32 = 32;
/// ERROR_ACCESS_DENIED, which a delete under an open handle also answers.
#[cfg(windows)]
const ERROR_ACCESS_DENIED: i32 = 5;
/// git's own `mingw_unlink` waits 0, 1, 10, 20 and 40 ms between tries.
#[cfg(windows)]
const UNLINK_RETRY_MS: &[u64] = &[0, 1, 10, 20, 40];

/// Best effort per file, as git's prune. On Windows libgit2 opens files without
/// `FILE_SHARE_DELETE`, so `DeleteFile` fails under another handle: raw error
/// 32 (sharing violation) or 5 (access denied) mean "leave it, next run", never
/// an abort. The raw error is read, not inferred, so `skipped_in_use` means
/// what it says. A loose object is read only there, which `remove_file`
/// refuses: the attribute is cleared and the unlink retried on git's ladder,
/// and put back when the retries run out, so a kept object keeps its
/// protection.
#[cfg(windows)]
fn unlink_best_effort(path: &Path) -> Unlink {
    let mut cleared_readonly = false;
    let mut last_error = None;
    for wait in UNLINK_RETRY_MS {
        if *wait > 0 {
            std::thread::sleep(Duration::from_millis(*wait));
        }
        match fs::remove_file(path) {
            Ok(()) => return Unlink::Gone,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Unlink::Gone,
            Err(e) => {
                last_error = e.raw_os_error();
                if !cleared_readonly {
                    cleared_readonly = clear_readonly(path);
                }
            }
        }
    }
    if cleared_readonly {
        restore_readonly(path);
    }
    match last_error {
        Some(ERROR_SHARING_VIOLATION) | Some(ERROR_ACCESS_DENIED) => Unlink::InUse,
        _ => Unlink::Failed,
    }
}

/// `EBUSY`: the one "somebody else holds this" answer a unix unlink has
/// (a file that is a mount point, a swap file, a running text image).
#[cfg(not(windows))]
const EBUSY: i32 = 16;

#[cfg(not(windows))]
fn unlink_best_effort(path: &Path) -> Unlink {
    match fs::remove_file(path) {
        Ok(()) => Unlink::Gone,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Unlink::Gone,
        Err(e) if e.raw_os_error() == Some(EBUSY) => Unlink::InUse,
        Err(_) => Unlink::Failed,
    }
}

// Clearing the read only bit makes a file world writable on unix, which the
// lint warns about. This is the windows branch, where the bit is
// `FILE_ATTRIBUTE_READONLY` and clearing it is the only way to unlink the
// object git wrote.
#[allow(clippy::permissions_set_readonly_false)]
#[cfg(windows)]
fn clear_readonly(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let mut perms = metadata.permissions();
    if !perms.readonly() {
        return false;
    }
    perms.set_readonly(false);
    fs::set_permissions(path, perms).is_ok()
}

#[cfg(windows)]
fn restore_readonly(path: &Path) {
    if let Ok(metadata) = fs::metadata(path) {
        let mut perms = metadata.permissions();
        perms.set_readonly(true);
        let _ = fs::set_permissions(path, perms);
    }
}

/// Checkouts already told about `core.logAllRefUpdates=always`, so the
/// sentence is said once and not on every write.
static REPORTED_LOG_ALL: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// `core.logAllRefUpdates=always` logs every ref update, `refs/joy/chats`
/// included, so lost chat commits enter the keep set through their reflog and
/// the sweep reclaims nothing. joy says so instead of silently doing nothing.
fn logs_every_ref_update(repo: &Repository) -> bool {
    repo.config()
        .and_then(|config| config.get_string("core.logAllRefUpdates"))
        .map(|value| value.eq_ignore_ascii_case("always"))
        .unwrap_or(false)
}

fn log_all_ref_updates_sentence(store: &Path) -> String {
    format!(
        "Warning: core.logAllRefUpdates=always is set in {}, so git keeps a reflog for every ref. \
Unreachable objects stay reachable through it and joy's maintenance can free almost nothing. \
Unset it, or set it to true, to let joy reclaim the store.",
        native(store)
    )
}

/// A path in the spelling the machine writes it in: libgit2 answers every path
/// with forward slashes, on Windows too.
fn native(path: &Path) -> String {
    let shown = path.display().to_string();
    #[cfg(windows)]
    let shown = shown.replace('/', "\\");
    shown
}

/// Say it once per store and process; answers whether this call said it. On
/// stderr and not only as a `tracing` event: the `joy` binary installs no
/// subscriber, so an event alone is dropped on the CLI, where the sentence is
/// needed. Desktop and platform get the event too.
fn report_log_all_ref_updates_once(git_dir: &Path) -> bool {
    {
        let mut guard = REPORTED_LOG_ALL.lock().unwrap_or_else(|e| e.into_inner());
        if !guard
            .get_or_insert_with(HashSet::new)
            .insert(git_dir.to_path_buf())
        {
            return false;
        }
    }
    eprintln!("{}", log_all_ref_updates_sentence(git_dir));
    tracing::warn!(
        store = %native(git_dir),
        "core.logAllRefUpdates=always keeps a reflog for every ref, so unreachable objects stay reachable and joy's maintenance can free almost nothing"
    );
    true
}

fn git(e: git2::Error) -> JoyError {
    JoyError::Git(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    // The one case that needs them holds an object open from a second
    // process, which takes a POSIX shell: unix only, and so are they.
    #[cfg(unix)]
    use std::io::{BufRead, BufReader, Write};

    fn repo() -> (tempfile::TempDir, Repository) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repository::init(dir.path()).unwrap();
        (dir, repo)
    }

    fn signature() -> git2::Signature<'static> {
        git2::Signature::new("joy", "joy@localhost", &git2::Time::new(1_760_000_000, 0)).unwrap()
    }

    /// A commit on a ref outside refs/heads (the chat store's shape: no reflog,
    /// so nothing but the ref itself keeps it).
    fn commit_on_ref(repo: &Repository, refname: &str, body: &str) -> Oid {
        let blob = repo.blob(body.as_bytes()).unwrap();
        let mut builder = repo.treebuilder(None).unwrap();
        builder.insert("body", blob, 0o100_644).unwrap();
        let tree = repo.find_tree(builder.write().unwrap()).unwrap();
        let parent = repo
            .refname_to_id(refname)
            .ok()
            .map(|oid| repo.find_commit(oid).unwrap());
        let parents: Vec<&git2::Commit> = parent.iter().collect();
        let sig = signature();
        let oid = repo
            .commit(None, &sig, &sig, body, &tree, &parents)
            .unwrap();
        repo.reference(refname, oid, true, body).unwrap();
        oid
    }

    /// An orphan commit with its own tree and blob: what a lost compare
    /// and swap leaves behind.
    fn orphan_commit(repo: &Repository, body: &str) -> Oid {
        let blob = repo.blob(body.as_bytes()).unwrap();
        let mut builder = repo.treebuilder(None).unwrap();
        builder.insert("body", blob, 0o100_644).unwrap();
        let tree = repo.find_tree(builder.write().unwrap()).unwrap();
        let sig = signature();
        repo.commit(None, &sig, &sig, body, &tree, &[]).unwrap()
    }

    fn backdate(path: &Path, age: Duration) {
        set_mtime(path, SystemTime::now() - age);
    }

    /// An object's mtime, set the way a case needs it. A loose object is read
    /// only (`FILE_ATTRIBUTE_READONLY` on Windows), which Windows refuses to
    /// open for write: the attribute is cleared for the one call and put back.
    #[allow(clippy::permissions_set_readonly_false)]
    fn set_mtime(path: &Path, when: SystemTime) {
        #[cfg(windows)]
        let was_readonly = {
            let readonly = fs::metadata(path).unwrap().permissions().readonly();
            if readonly {
                let mut perms = fs::metadata(path).unwrap().permissions();
                perms.set_readonly(false);
                fs::set_permissions(path, perms).unwrap();
            }
            readonly
        };
        #[allow(deprecated)]
        filetime::set_file_mtime(path, filetime::FileTime::from_system_time(when)).unwrap();
        #[cfg(windows)]
        if was_readonly {
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(path, perms).unwrap();
        }
    }

    fn eager() -> Options {
        // The grace window is a parameter so a test can ask for "everything old
        // enough"; the product constants are asserted in their own cases below.
        Options {
            grace: Duration::ZERO,
            ..Options::foreign_checkout()
        }
    }

    #[test]
    fn the_sweep_reclaims_lost_commits_and_keeps_every_reference() {
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/joy/chats", "chat one");
        let tip = commit_on_ref(&repo, "refs/joy/chats", "chat two");
        for n in 0..40 {
            orphan_commit(&repo, &format!("lost race {n}"));
        }
        let before = loose_objects(dir.path().join(".git").as_path()).len();

        let outcome = maintain(&repo, &eager()).unwrap();

        assert!(
            outcome.removed_unreferenced >= 40,
            "every lost commit and its tree and blob should go: {outcome:?}"
        );
        assert!(
            loose_objects(dir.path().join(".git").as_path()).len() < before / 2,
            "the store should shrink markedly"
        );
        let mut walk = repo.revwalk().unwrap();
        walk.push(tip).unwrap();
        let history: Vec<Oid> = walk.map(|oid| oid.unwrap()).collect();
        assert_eq!(history.len(), 2, "the whole chat history survives");
        for oid in history {
            let commit = repo.find_commit(oid).unwrap();
            let tree = commit.tree().unwrap();
            let entry = tree.get_name("body").unwrap();
            assert!(entry.to_object(&repo).unwrap().peel_to_blob().is_ok());
        }
    }

    #[test]
    fn an_object_younger_than_the_grace_window_survives() {
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/joy/chats", "a chat");
        let orphan = orphan_commit(&repo, "written a moment ago");
        let path = loose_path(&dir.path().join(".git"), orphan);
        assert!(path.exists());

        let outcome = maintain(&repo, &Options::foreign_checkout()).unwrap();

        assert!(path.exists(), "a fresh object is inside the grace window");
        assert!(outcome.kept_young >= 1);
        assert_eq!(outcome.removed_unreferenced, 0);
        assert!(repo.find_commit(orphan).is_ok());
    }

    #[test]
    fn an_object_older_than_the_grace_window_goes() {
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/joy/chats", "a chat");
        let orphan = orphan_commit(&repo, "from another month");
        let path = loose_path(&dir.path().join(".git"), orphan);
        backdate(&path, GRACE_FOREIGN_CHECKOUT + Duration::from_secs(60));

        let outcome = maintain(&repo, &Options::foreign_checkout()).unwrap();

        assert!(
            !path.exists(),
            "an object past the window goes: {outcome:?}"
        );
        assert_eq!(outcome.removed_unreferenced, 1);
    }

    #[test]
    fn an_mtime_in_the_future_is_left_alone() {
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/joy/chats", "a chat");
        let orphan = orphan_commit(&repo, "a skewed mount");
        let path = loose_path(&dir.path().join(".git"), orphan);
        let ahead = SystemTime::now() + Duration::from_secs(3600);
        set_mtime(&path, ahead);

        let outcome = maintain(&repo, &eager()).unwrap();

        assert!(path.exists(), "no age statement is possible, so no unlink");
        assert_eq!(outcome.skipped_future_mtime, 1);
    }

    #[test]
    fn the_reflog_of_a_branch_keeps_its_older_commits() {
        let (dir, repo) = repo();
        let first = commit_on_ref(&repo, "refs/heads/main", "one");
        let second = commit_on_ref(&repo, "refs/heads/main", "two");
        // Move the branch back: the second commit is now reachable only through
        // the reflog, which is what git keeps.
        repo.reference("refs/heads/main", first, true, "back to one")
            .unwrap();
        let path = loose_path(&dir.path().join(".git"), second);
        backdate(&path, GRACE_FOREIGN_CHECKOUT + Duration::from_secs(60));

        maintain(&repo, &Options::foreign_checkout()).unwrap();

        assert!(
            repo.find_commit(second).is_ok(),
            "a commit in the reflog stays readable"
        );
    }

    #[test]
    fn a_pack_is_never_deleted() {
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/joy/chats", "a chat");
        maintain(&repo, &eager()).unwrap();
        let pack_dir = dir.path().join(".git").join("objects").join("pack");
        let packs = pack_files(&pack_dir);
        assert!(!packs.is_empty(), "the keep set was packed");

        commit_on_ref(&repo, "refs/joy/chats", "another chat");
        maintain(&repo, &eager()).unwrap();
        for pack in &packs {
            assert!(pack.is_file(), "{} was deleted", pack.display());
        }
    }

    #[test]
    fn the_estimate_and_the_time_floor_gate_the_run() {
        let (dir, repo) = repo();
        let git_dir = dir.path().join(".git");
        assert_eq!(estimate_loose_objects(&git_dir), 0);
        commit_on_ref(&repo, "refs/joy/chats", "a chat");
        assert!(maintain_if_due(&repo, &Options::foreign_checkout())
            .unwrap()
            .is_none());

        // 27 entries in one fanout directory are 6912 estimated objects,
        // which is git's own trigger.
        let fanout = git_dir.join("objects").join(FANOUT_SAMPLE);
        fs::create_dir_all(&fanout).unwrap();
        for n in 0..27 {
            fs::write(fanout.join(format!("{n:038x}")), b"").unwrap();
        }
        assert!(estimate_loose_objects(&git_dir) >= LOOSE_OBJECT_THRESHOLD);
        assert!(maintain_if_due(&repo, &Options::foreign_checkout())
            .unwrap()
            .is_some());
        assert!(maintain_if_due(&repo, &Options::foreign_checkout())
            .unwrap()
            .is_none());

        // A CLI command is one process per write, so the floor is kept on disk
        // too: forget what this process remembers about this store (the map
        // belongs to the whole test binary) and the floor still holds.
        LAST_RUN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .unwrap()
            .remove(&store_key(&repo));
        assert!(stamp_path(&store_key(&repo)).is_file());
        assert!(maintain_if_due(&repo, &Options::foreign_checkout())
            .unwrap()
            .is_none());
    }

    #[test]
    fn log_all_ref_updates_always_is_detected_and_said_once() {
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/joy/chats", "a chat");
        repo.config()
            .unwrap()
            .set_str("core.logAllRefUpdates", "always")
            .unwrap();

        let outcome = maintain(&repo, &eager()).unwrap();

        assert!(outcome.log_all_ref_updates_always);
        // The run above is the first report for this store, so a second ask
        // must answer false.
        let store = repo.commondir().to_path_buf();
        assert!(
            !report_log_all_ref_updates_once(&store),
            "the run must have reported it already, and only once"
        );
        let sentence = log_all_ref_updates_sentence(&store);
        assert!(sentence.contains("core.logAllRefUpdates=always"));
        // The path the machine writes, not libgit2's (`commondir` has forward
        // slashes on Windows too). The directory's own name is compared: on the
        // Windows runner the temp root is RUNNER~1 in the environment and
        // runneradmin in libgit2.
        let name = dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(sentence.contains(&name), "{sentence}");
        assert!(
            !sentence.contains('/') || cfg!(not(windows)),
            "the machine's own separators are expected: {sentence}"
        );
    }

    #[test]
    fn the_log_all_sentence_is_said_once_per_store() {
        let store = tempfile::tempdir().unwrap();
        assert!(report_log_all_ref_updates_once(store.path()));
        assert!(!report_log_all_ref_updates_once(store.path()));
    }

    /// `owned_store` has no caller, so this pins its constant.
    #[test]
    fn the_two_grace_windows_are_the_ones_the_design_names() {
        assert_eq!(
            Options::foreign_checkout().grace,
            Duration::from_secs(14 * 24 * 60 * 60)
        );
        assert_eq!(
            Options::owned_store().grace,
            Duration::from_secs(24 * 60 * 60)
        );
        assert_eq!(
            Options::owned_store().loose_threshold,
            Options::foreign_checkout().loose_threshold
        );
    }

    #[test]
    fn a_damaged_object_is_skipped_instead_of_ending_maintenance() {
        let (dir, repo) = repo();
        let blob = repo.blob(b"the object that goes bad").unwrap();
        let mut builder = repo.treebuilder(None).unwrap();
        builder.insert("body", blob, 0o100_644).unwrap();
        let tree = repo.find_tree(builder.write().unwrap()).unwrap();
        let sig = signature();
        let commit = repo.commit(None, &sig, &sig, "a chat", &tree, &[]).unwrap();
        repo.reference("refs/joy/chats", commit, true, "a chat")
            .unwrap();
        // Damage the blob in place: the name is still a valid object id, so it
        // is in the keep set through the tree, and nothing can read it. A loose
        // object file is created read only, so it is replaced rather than
        // written over.
        let damaged = loose_path(&dir.path().join(".git"), blob);
        fs::remove_file(&damaged).unwrap();
        fs::write(&damaged, b"not zlib, not an object").unwrap();

        let outcome = maintain(&repo, &eager()).unwrap();

        assert!(outcome.skipped_unpackable >= 1, "{outcome:?}");
        assert!(damaged.exists(), "a keep set object is never swept");
        let second = maintain(&repo, &eager()).unwrap();
        assert!(second.skipped_unpackable >= 1, "{second:?}");
    }

    /// `Oid::from_str` accepts any prefix of 1 to 40 hex characters and zero
    /// fills the rest, so a short all hex file name would become an object id
    /// nothing keeps, and the sweep would unlink a file that is not an object.
    #[test]
    fn a_short_hex_file_name_is_not_an_object() {
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/joy/chats", "a chat");
        let stray = dir.path().join(".git").join("objects").join("ab");
        fs::create_dir_all(&stray).unwrap();
        let stray = stray.join("cd");
        fs::write(&stray, b"somebody left this here").unwrap();
        backdate(&stray, GRACE_FOREIGN_CHECKOUT + Duration::from_secs(60));

        let found = loose_objects(&dir.path().join(".git"));
        assert!(
            !found.iter().any(|object| object.path == stray),
            "a name shorter than 38 hex digits is not an object name"
        );
        maintain(&repo, &eager()).unwrap();
        assert!(stray.exists(), "and the sweep leaves it where it is");
    }

    #[test]
    fn a_lost_commit_can_be_discarded_by_id() {
        let (dir, repo) = repo();
        let orphan = orphan_commit(&repo, "a lost race");
        let path = loose_path(&dir.path().join(".git"), orphan);
        assert!(path.exists());

        assert!(discard_loose_object(&repo, orphan));

        assert!(!path.exists());
        assert!(discard_loose_object(&repo, orphan));
    }

    /// A second process holding an object open does not break the sweep. The
    /// object is in the keep set, so its loose copy goes (class A) and readers
    /// find it in the pack; the child keeps its descriptor and still reads the
    /// bytes, as an unlink under a live reader behaves on unix.
    #[cfg(unix)]
    #[test]
    fn a_second_process_holding_an_object_open_does_not_break_the_sweep() {
        let (dir, repo) = repo();
        let tip = commit_on_ref(&repo, "refs/joy/chats", "a chat somebody is reading");
        let path = loose_path(&dir.path().join(".git"), tip);
        let size = fs::metadata(&path).unwrap().len();

        // The child opens the loose object, says so, waits for a line, then
        // reads the file through the descriptor it still holds. A host without
        // a POSIX shell cannot be asked this, so the case stops instead of
        // failing.
        let spawned = joy_process::command("sh")
            .arg("-c")
            .arg("exec 3< \"$1\"; echo open; read _; wc -c <&3")
            .arg("sh")
            .arg(&path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn();
        let Ok(mut child) = spawned else {
            eprintln!("skipped: no POSIX shell on PATH to hold an object open");
            return;
        };
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "open");

        let outcome = maintain(&repo, &eager()).unwrap();
        assert!(outcome.removed_packed >= 1, "{outcome:?}");
        assert!(!path.exists(), "the loose copy is in the pack now");
        assert!(
            repo.find_commit(tip).is_ok(),
            "and every reader still finds the object"
        );

        child.stdin.take().unwrap().write_all(b"\n").unwrap();
        let mut bytes = String::new();
        out.read_line(&mut bytes).unwrap();
        child.wait().unwrap();
        assert_eq!(
            bytes.trim().parse::<u64>().unwrap(),
            size,
            "the held descriptor still reads the whole object"
        );
    }
    /// The chat transport holds the per checkout gate across the whole write,
    /// and the write calls maintenance. A `try_lock` on that gate answers
    /// `WouldBlock` on the same thread.
    #[test]
    fn maintenance_runs_while_the_write_path_holds_the_checkout_gate() {
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/joy/chats", "a chat");
        let fanout = dir.path().join(".git").join("objects").join(FANOUT_SAMPLE);
        fs::create_dir_all(&fanout).unwrap();
        for n in 0..27 {
            fs::write(fanout.join(format!("{n:038x}")), b"").unwrap();
        }

        let gate = crate::vcs::forge::checkout_gate(dir.path());
        let _held = gate.lock().unwrap_or_else(|e| e.into_inner());

        assert!(
            maintain_if_due(&repo, &Options::foreign_checkout())
                .unwrap()
                .is_some(),
            "the write path's own gate must not silence maintenance"
        );
    }

    /// In a linked worktree `repo.path()` is `.git/worktrees/<name>`, which has
    /// no object store: every path has to come off the common directory or the
    /// run is a silent no-op that reports success.
    #[test]
    fn a_linked_worktree_maintains_the_shared_object_store() {
        let (dir, repo) = repo();
        let tip = commit_on_ref(&repo, "refs/heads/main", "one");
        repo.set_head("refs/heads/main").unwrap();
        let _ = tip;
        // A second tempdir, never a fixed name: a path like
        // `/tmp/linked-worktree` is shared by every concurrent run of this
        // binary and a failing run would leave it behind.
        let outside = tempfile::tempdir().unwrap();
        let wt_dir = outside.path().join("linked-worktree");
        let worktree = repo.worktree("linked", &wt_dir, None).unwrap();
        let wrepo = Repository::open_from_worktree(&worktree).unwrap();

        let common = dir.path().join(".git");
        assert_ne!(wrepo.path(), common.as_path());
        let orphan = orphan_commit(&repo, "a lost race");
        let path = loose_path(&common, orphan);
        backdate(&path, GRACE_FOREIGN_CHECKOUT + Duration::from_secs(60));
        let fanout = common.join("objects").join(FANOUT_SAMPLE);
        fs::create_dir_all(&fanout).unwrap();
        for n in 0..27 {
            fs::write(fanout.join(format!("{n:038x}")), b"").unwrap();
        }

        assert!(estimate_loose_objects(wrepo.commondir()) >= LOOSE_OBJECT_THRESHOLD);
        let outcome = maintain_if_due(&wrepo, &Options::foreign_checkout())
            .unwrap()
            .expect("a linked worktree sees the store it shares");

        assert!(outcome.loose_seen > 0, "{outcome:?}");
        assert!(!path.exists(), "the sweep reaches the shared store");
        let second = orphan_commit(&repo, "another lost race");
        let second_path = loose_path(&common, second);
        assert!(second_path.exists());
        assert!(discard_loose_object(&wrepo, second));
        assert!(!second_path.exists());
    }

    #[test]
    fn a_keep_set_over_budget_abandons_the_run_instead_of_sweeping_blind() {
        let (dir, repo) = repo();
        let tip = commit_on_ref(&repo, "refs/joy/chats", "a chat");
        let orphan = orphan_commit(&repo, "old enough to go");
        let path = loose_path(&dir.path().join(".git"), orphan);
        backdate(&path, GRACE_FOREIGN_CHECKOUT + Duration::from_secs(60));

        let outcome = maintain(
            &repo,
            &Options {
                keep_set_budget: Duration::ZERO,
                ..eager()
            },
        )
        .unwrap();

        assert!(outcome.abandoned_keep_set_budget, "{outcome:?}");
        assert_eq!(outcome.removed_unreferenced, 0);
        assert_eq!(outcome.removed_packed, 0);
        assert_eq!(outcome.packed, 0);
        assert!(path.exists(), "nothing is swept without a full keep set");
        assert!(repo.find_commit(tip).is_ok());
    }

    #[test]
    fn a_small_store_is_packed_however_long_the_machine_stalls() {
        let (_dir, repo) = repo();
        let tip = commit_on_ref(&repo, "refs/joy/chats", "a chat");
        let path = sweepable(&repo);

        let outcome = maintain(
            &repo,
            &Options {
                keep_set_budget: Duration::from_nanos(1),
                ..eager()
            },
        )
        .unwrap();

        assert!(!outcome.abandoned_keep_set_budget, "{outcome:?}");
        assert!(outcome.packed > 0, "{outcome:?}");
        assert!(!path.exists(), "the sweep ran as well");
        assert!(repo.find_commit(tip).is_ok());
    }

    #[test]
    fn a_large_store_is_held_to_its_time() {
        let mut out_of_time = Budget::new(Duration::from_nanos(1)).unwrap();
        assert!((0..KEEP_SET_FLOOR).all(|_| !out_of_time.spent()));
        assert!((0..256).any(|_| out_of_time.spent()));

        let mut in_time = Budget::new(Duration::from_secs(3600)).unwrap();
        assert!((0..KEEP_SET_FLOOR * 2).all(|_| !in_time.spent()));
    }

    /// One lost commit, old enough to go: whether the sweep ran is
    /// whether its loose file is still there.
    fn sweepable(repo: &Repository) -> PathBuf {
        let path = loose_path(repo.commondir(), orphan_commit(repo, "a lost race"));
        backdate(&path, GRACE_FOREIGN_CHECKOUT + Duration::from_secs(60));
        path
    }

    fn assert_nothing_swept(repo: &Repository) {
        let before = loose_objects(repo.commondir()).len();
        let outcome = maintain(repo, &eager()).unwrap();
        assert!(outcome.abandoned_keep_set_budget, "{outcome:?}");
        assert_eq!(loose_objects(repo.commondir()).len(), before);
    }

    /// libgit2 skips a loose reference it cannot parse without an error, so its
    /// history would look unreachable and be swept.
    #[test]
    fn a_damaged_loose_reference_stops_the_sweep() {
        let (dir, repo) = repo();
        let tip = commit_on_ref(&repo, "refs/joy/chats", "a chat");
        sweepable(&repo);
        for damaged in ["", "not an object id"] {
            fs::write(dir.path().join(".git/refs/joy/chats"), damaged).unwrap();
            assert_nothing_swept(&repo);
        }
        assert!(repo.find_commit(tip).is_ok());
    }

    /// With an older value in packed-refs libgit2 answers that one, and
    /// the commits since then are the ones that would go.
    #[test]
    fn a_damaged_loose_reference_over_a_packed_one_stops_the_sweep() {
        let (dir, repo) = repo();
        let old = commit_on_ref(&repo, "refs/joy/chats", "one");
        let new = commit_on_ref(&repo, "refs/joy/chats", "two");
        let git = dir.path().join(".git");
        fs::write(git.join("packed-refs"), format!("{old} refs/joy/chats\n")).unwrap();
        fs::write(git.join("refs/joy/chats"), "").unwrap();
        assert_nothing_swept(&repo);
        assert!(repo.find_commit(new).is_ok());
    }

    #[test]
    fn a_damaged_index_or_packed_refs_stops_the_sweep() {
        for file in ["index", "packed-refs"] {
            let (dir, repo) = repo();
            sweepable(&repo);
            fs::write(dir.path().join(".git").join(file), "damaged").unwrap();
            assert_nothing_swept(&repo);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_reflog_stops_the_sweep() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/heads/main", "one");
        sweepable(&repo);
        let log = dir.path().join(".git/logs/refs/heads/main");
        fs::set_permissions(&log, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&log).is_ok() {
            return; // root reads everything: there is no failure to show
        }
        assert_nothing_swept(&repo);
    }

    /// Absent is no read failure: an unborn branch, a bare repository, a
    /// reference whose reflog cannot be created, a lock, a file no git takes
    /// for a reference.
    #[test]
    fn what_is_not_there_does_not_stop_the_sweep() {
        let (_dir, fresh) = repo();
        let path = sweepable(&fresh);
        maintain(&fresh, &eager()).unwrap();
        assert!(!path.exists(), "fresh");

        let dir = tempfile::tempdir().unwrap();
        let bare = Repository::init_bare(dir.path()).unwrap();
        commit_on_ref(&bare, "refs/joy/chats", "a chat");
        let path = sweepable(&bare);
        maintain(&bare, &eager()).unwrap();
        assert!(!path.exists(), "bare");

        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/tags/topic/one", "a tag");
        let git = dir.path().join(".git");
        fs::create_dir_all(git.join("logs/refs/tags")).unwrap();
        fs::write(git.join("logs/refs/tags/topic"), "").unwrap();
        fs::write(git.join("refs/heads/main.lock"), "").unwrap();
        fs::write(git.join("refs/.DS_Store"), "x").unwrap();
        fs::write(git.join("refs/heads/link"), "ref: refs/heads/not-there\n").unwrap();
        let path = sweepable(&repo);
        maintain(&repo, &eager()).unwrap();
        assert!(!path.exists(), "odd but sound");
    }

    /// The concurrency argument rests on another process being able to protect
    /// an object with `utimes`, so the freshen probe must never write on an
    /// object itself: a freshen that landed between joy's stat and probe would
    /// be erased.
    #[test]
    fn the_freshen_probe_leaves_every_object_mtime_where_it_was() {
        let (dir, repo) = repo();
        commit_on_ref(&repo, "refs/joy/chats", "a chat");
        let orphan = orphan_commit(&repo, "inside the window");
        let path = loose_path(&dir.path().join(".git"), orphan);
        let before = fs::metadata(&path).unwrap().modified().unwrap();

        maintain(&repo, &Options::foreign_checkout()).unwrap();

        assert!(path.exists());
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            before,
            "the probe must not touch an object's mtime"
        );
        for fanout in fs::read_dir(dir.path().join(".git").join("objects"))
            .unwrap()
            .flatten()
        {
            for entry in fs::read_dir(fanout.path()).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                assert!(!name.starts_with("tmp_joy_"), "left {name} behind");
            }
        }
    }
}
