// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Which item changes of a job's copy are taken.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::Path;

use git2::{ObjectType, Oid, Repository, Tree};

use super::place::{Budget, Dir, Kind};
use super::tree::{has_length, is_blob};
use super::{git, ItemRights, LeftOut, Stop};
use crate::event_log::{files, EventType};
use crate::model::item::{item_filename, Comment, Item, ItemType, JobFeedback};

const FILE: u64 = 16 << 20;
const LINE: usize = 64 << 10;
const DEPTH: usize = 8;

/// One file of `.joy` that is not as the start commit has it.
struct Change {
    path: String,
    old: Option<Oid>,
    new: Option<Vec<u8>>,
}

pub(super) struct Accepted {
    /// The new content of a file, or none for one that goes.
    pub(super) files: BTreeMap<String, Option<Vec<u8>>>,
    /// Log lines about commands joy itself denied; they stay out.
    pub(super) denied: usize,
    pub(super) left_out: LeftOut,
}

impl Accepted {
    pub(super) fn nothing_of(path: &str) -> Self {
        let mut left_out = LeftOut::default();
        left_out.add(path);
        Self {
            files: BTreeMap::new(),
            denied: 0,
            left_out,
        }
    }
}

fn joy_tree<'r>(repo: &'r Repository, start: &Tree<'_>) -> Result<Tree<'r>, Stop> {
    match start.get_name(".joy") {
        Some(entry) => repo.find_tree(entry.id()).map_err(git),
        None => Err(anyhow::anyhow!("the start commit has no .joy").into()),
    }
}

/// What `joy`, a `.joy` directory, has other than the tree it started as, in
/// the order of the paths.
fn changes_of(
    repo: &Repository,
    joy: &Dir,
    old: &Tree<'_>,
    budget: &mut Budget,
    left_out: &mut LeftOut,
) -> Result<Vec<Change>, Stop> {
    for (rule, _) in crate::init::GITIGNORE_BASE_ENTRIES {
        repo.add_ignore_rule(rule).map_err(git)?;
    }
    let mut compare = Compare {
        repo,
        budget,
        changes: Vec::new(),
        left_out,
    };
    compare.dir(joy, ".joy", Some(old), 0)?;
    let mut changes = compare.changes;
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}

/// Names what the working tree of the code has changed below `.joy`.
pub(super) fn left_over(
    repo: &Repository,
    worktree: &Dir,
    start: &Tree<'_>,
    budget: &mut Budget,
    left_out: &mut LeftOut,
) -> Result<(), Stop> {
    if start.get_name(".joy").is_none() {
        return Ok(());
    }
    let Ok(joy) = worktree.dir(OsStr::new(".joy")) else {
        left_out.add(".joy");
        return Ok(());
    };
    let old = joy_tree(repo, start)?;
    for change in changes_of(repo, &joy, &old, budget, left_out)? {
        left_out.add(change.path);
    }
    Ok(())
}

pub(super) fn accept(
    repo: &Repository,
    joy: &Dir,
    start: &Tree<'_>,
    base: &str,
    rights: &ItemRights,
) -> Result<Accepted, Stop> {
    let old = joy_tree(repo, start)?;
    let mut left_out = LeftOut::default();
    let changes = changes_of(repo, joy, &old, &mut Budget::new(), &mut left_out)?;
    let known = Known::read(repo, &old, rights)?;
    let mut files = BTreeMap::new();
    let mut denied = 0;
    let mut written: BTreeMap<String, Vec<(String, Vec<u8>)>> = BTreeMap::new();
    let mut gone = BTreeSet::new();
    for Change { path, old, new } in changes {
        let Some(new) = new else {
            gone.insert(path);
            continue;
        };
        if files::is_writer_path(&path) {
            let old = old.map(|id| text_of(repo, id)).transpose()?;
            let log = log_file(&path, old.as_deref(), &new, base, rights, &known)?;
            denied += log.denied;
            if log.foreign {
                left_out.add(path.as_str());
            }
            if let Some(text) = log.text {
                files.insert(path, Some(text.into_bytes()));
            }
            continue;
        }
        match known.item_of(&path, &new, rights.job) {
            Some(id) => written.entry(id).or_default().push((path, new)),
            None => left_out.add(path),
        }
    }
    for (id, mut found) in written {
        let before = &known.paths[&id];
        let at = match found.iter().position(|(path, _)| path == before) {
            None if !gone.contains(before) => None,
            at => Some(at.unwrap_or(0)),
        };
        let taken = at.map(|at| found.remove(at));
        for (path, _) in found {
            left_out.add(path);
        }
        let Some((path, new)) = taken else { continue };
        gone.remove(before);
        match known.job.as_ref().filter(|(own, _)| own == before) {
            Some((own, start)) => {
                let Some(item) = parsed(&new) else { continue };
                let (text, whole) = own_job(&text_of(repo, *start)?, &item, rights.member)?;
                if let Some(text) = text {
                    files.insert(own.clone(), Some(text.into_bytes()));
                }
                if !whole {
                    left_out.add(path);
                }
            }
            None => {
                let path = taken_name(&path, before, &id, &new);
                if path != *before {
                    files.insert(before.clone(), None);
                }
                files.insert(path, Some(new));
            }
        }
    }
    for path in gone {
        left_out.add(path);
    }
    Ok(Accepted {
        files,
        denied,
        left_out,
    })
}

fn is_item_file(path: &str, dir: &str) -> bool {
    path.strip_prefix(".joy/")
        .and_then(|p| p.strip_prefix(dir)?.strip_prefix('/'))
        .is_some_and(|name| {
            !name.contains('/') && !name.starts_with('.') && name.ends_with(".yaml")
        })
}

fn text_of(repo: &Repository, id: Oid) -> Result<String, Stop> {
    let blob = repo.find_blob(id).map_err(git)?;
    String::from_utf8(blob.content().to_vec())
        .map_err(|_| anyhow::anyhow!("a file of the start commit is no text").into())
}

fn parsed(bytes: &[u8]) -> Option<Item> {
    serde_yaml_ng::from_str(std::str::from_utf8(bytes).ok()?).ok()
}

struct Compare<'a> {
    repo: &'a Repository,
    budget: &'a mut Budget,
    changes: Vec<Change>,
    left_out: &'a mut LeftOut,
}

impl Compare<'_> {
    /// The differences between a directory and the tree it started as. What is
    /// neither a directory nor a readable file is left out, unless git ignores
    /// it.
    fn dir(
        &mut self,
        dir: &Dir,
        at: &str,
        old: Option<&Tree<'_>>,
        depth: usize,
    ) -> Result<(), Stop> {
        if depth > DEPTH {
            self.left_out.add(at);
            return Ok(());
        }
        let mut seen = BTreeSet::new();
        for name in dir.names(self.budget)? {
            let Some(text) = name.to_str() else {
                self.left_out
                    .add(format!("{at}/{}", name.to_string_lossy()));
                continue;
            };
            seen.insert(text.to_string());
            let path = format!("{at}/{text}");
            let before = old.and_then(|t| t.get_name(text));
            let Ok(kind) = dir.kind(&name) else {
                self.left_out.add(path);
                continue;
            };
            if before.is_none() {
                let asked = match kind {
                    Kind::Dir => format!("{path}/"),
                    _ => path.clone(),
                };
                if self.repo.is_path_ignored(Path::new(&asked)).map_err(git)? {
                    continue;
                }
            }
            let blob = before
                .as_ref()
                .filter(|b| b.kind() == Some(ObjectType::Blob))
                .map(|b| b.id());
            match kind {
                Kind::Dir if blob.is_none() => {
                    let below = before
                        .as_ref()
                        .map(|b| self.repo.find_tree(b.id()))
                        .transpose()
                        .map_err(git)?;
                    match dir.dir(&name) {
                        Ok(inner) => self.dir(&inner, &path, below.as_ref(), depth + 1)?,
                        Err(_) => self.left_out.add(path),
                    }
                }
                Kind::File { .. } if before.is_none() || blob.is_some() => {
                    self.file(dir, &name, path, blob)?
                }
                _ => self.left_out.add(path),
            }
        }
        for entry in old.into_iter().flat_map(|t| t.iter()) {
            let name = entry.name().unwrap_or_default();
            if seen.contains(name) {
                continue;
            }
            let path = format!("{at}/{name}");
            if entry.kind() == Some(ObjectType::Blob) {
                self.changes.push(Change {
                    path,
                    old: Some(entry.id()),
                    new: None,
                });
            } else {
                self.left_out.add(path);
            }
        }
        Ok(())
    }

    fn file(
        &mut self,
        dir: &Dir,
        name: &OsStr,
        path: String,
        old: Option<Oid>,
    ) -> Result<(), Stop> {
        let Ok((file, len)) = dir.file(name) else {
            self.left_out.add(path);
            return Ok(());
        };
        let as_long = old.map(|id| has_length(self.repo, id, len)).transpose()?;
        if len > FILE && as_long != Some(true) {
            self.left_out.add(path);
            return Ok(());
        }
        self.budget.bytes(len)?;
        if let Some(id) = old {
            if is_blob(self.repo, id, file, len)? {
                return Ok(());
            }
        }
        match dir.read(name, FILE) {
            Ok(new) => self.changes.push(Change {
                path,
                old,
                new: Some(new),
            }),
            Err(_) => self.left_out.add(path),
        }
        Ok(())
    }
}

/// What the start commit says: the job, its scope, and all that lies below it.
struct Known {
    allowed: BTreeSet<String>,
    paths: BTreeMap<String, String>,
    job: Option<(String, Oid)>,
}

impl Known {
    fn read(repo: &Repository, joy: &Tree<'_>, rights: &ItemRights) -> Result<Self, Stop> {
        let mut paths = BTreeMap::new();
        let mut parents: BTreeMap<String, String> = BTreeMap::new();
        for (name, id) in blobs(repo, joy, "items")? {
            let path = format!(".joy/items/{name}");
            let blob = repo.find_blob(id).map_err(git)?;
            if joy_crypt::zone::looks_like_blob(blob.content()) {
                if let Some(id) = rights.scope.iter().find(|id| names_id(&name, id)) {
                    paths.insert(id.clone(), path);
                }
                continue;
            }
            let Some(item) = parsed(blob.content()) else {
                continue;
            };
            if let Some(parent) = item.parent {
                parents.insert(item.id.clone(), parent);
            }
            paths.insert(item.id, path);
        }
        let mut short: BTreeMap<&str, Option<&str>> = BTreeMap::new();
        for id in paths.keys() {
            if let Some((stem, _)) = id.rsplit_once('-').filter(|(_, hash)| is_hash(hash)) {
                short
                    .entry(stem)
                    .and_modify(|e| *e = None)
                    .or_insert(Some(id));
            }
        }
        let full = |id: &str| -> String {
            if paths.contains_key(id) {
                return id.to_string();
            }
            short.get(id).copied().flatten().unwrap_or(id).to_string()
        };
        let mut allowed: BTreeSet<String> = rights.scope.iter().map(|id| full(id)).collect();
        loop {
            let more: Vec<String> = parents
                .iter()
                .filter(|(id, parent)| !allowed.contains(*id) && allowed.contains(&full(parent)))
                .map(|(id, _)| id.clone())
                .collect();
            if more.is_empty() {
                break;
            }
            allowed.extend(more);
        }
        let mut job = None;
        for (name, id) in blobs(repo, joy, "jobs")? {
            let path = format!(".joy/jobs/{name}");
            let blob = repo.find_blob(id).map_err(git)?;
            if parsed(blob.content()).is_some_and(|item| item.id == rights.job) {
                paths.insert(rights.job.to_string(), path.clone());
                job = Some((path, id));
            }
        }
        allowed.remove(rights.job);
        Ok(Self {
            allowed,
            paths,
            job,
        })
    }

    /// The id of the item the job may change whose new content `bytes` is.
    fn item_of(&self, path: &str, bytes: &[u8], job: &str) -> Option<String> {
        if is_item_file(path, "jobs") {
            let item = parsed(bytes)?;
            return (item.id == job && self.job.is_some()).then_some(item.id);
        }
        if !is_item_file(path, "items") {
            return None;
        }
        let name = path.rsplit('/').next().unwrap_or_default();
        if joy_crypt::zone::looks_like_blob(bytes) {
            return self
                .allowed
                .iter()
                .find(|id| names_id(name, id) && self.paths.contains_key(*id))
                .cloned();
        }
        let item = parsed(bytes)?;
        let was = self.paths.iter().find(|(_, p)| *p == path);
        let fits = item.item_type != ItemType::Job
            && names_id(name, &item.id)
            && self.allowed.contains(&item.id)
            && self.paths.contains_key(&item.id)
            && was.is_none_or(|(id, _)| *id == item.id);
        fits.then_some(item.id)
    }

    fn may_log(&self, job: &str, target: &str) -> bool {
        target == job || (self.allowed.contains(target) && self.paths.contains_key(target))
    }
}

fn is_hash(text: &str) -> bool {
    text.len() == 2 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether the file name is one of item `id`, not of one whose id only begins
/// the same way.
fn names_id(name: &str, id: &str) -> bool {
    let Some(rest) = name.strip_prefix(id) else {
        return false;
    };
    if rest == ".yaml" {
        return true;
    }
    let Some(title) = rest.strip_prefix('-') else {
        return false;
    };
    let word = title.split(['-', '.']).next().unwrap_or_default();
    id.rsplit('-').next().is_some_and(is_hash) || !is_hash(word)
}

/// The name a taken item gets: the one it has in the project, or the one joy
/// gives it.
fn taken_name(path: &str, before: &str, id: &str, bytes: &[u8]) -> String {
    if path == before {
        return path.to_string();
    }
    if let Some(item) = parsed(bytes) {
        return format!(".joy/items/{}", item_filename(id, &item.title));
    }
    let title = path
        .strip_prefix(".joy/items/")
        .and_then(|name| name.strip_prefix(id)?.strip_suffix(".yaml"))
        .unwrap_or_default();
    if path == format!(".joy/items/{}", item_filename(id, title)) {
        path.to_string()
    } else {
        before.to_string()
    }
}

fn blobs(repo: &Repository, joy: &Tree<'_>, dir: &str) -> Result<Vec<(String, Oid)>, Stop> {
    let Some(entry) = joy.get_name(dir) else {
        return Ok(Vec::new());
    };
    let tree = repo.find_tree(entry.id()).map_err(git)?;
    let found = tree
        .iter()
        .filter(|e| e.kind() == Some(ObjectType::Blob))
        .filter_map(|e| Some((e.name().ok()?.to_string(), e.id())))
        .collect();
    Ok(found)
}

fn actor(by: &str) -> &str {
    by.split(" delegated-by:").next().unwrap_or_default()
}

/// The job file as it started, with what its member may add: new comments of
/// its own, and that an answer is awaited. None when it adds nothing. False
/// when `new` has any other change.
fn own_job(old: &str, new: &Item, member: &str) -> Result<(Option<String>, bool), Stop> {
    let mut item: Item = serde_yaml_ng::from_str(old)
        .map_err(|_| anyhow::anyhow!("the job file of the start commit cannot be read"))?;
    let own = |comment: &Comment| actor(comment.author.id()) == member;
    let added: Vec<Comment> = new
        .comments
        .iter()
        .filter(|c| own(c) && !item.comments.iter().any(|o| own(o) && o.date == c.date))
        .cloned()
        .map(|mut comment| {
            comment.edits.retain(|edit| actor(edit.by.id()) == member);
            comment
        })
        .collect();
    let feedback = |item: &Item| item.job.as_ref().and_then(|j| j.feedback);
    let asks = feedback(new) == Some(JobFeedback::Awaited)
        && feedback(&item) != Some(JobFeedback::Awaited);
    let adds = !added.is_empty() || asks;
    item.comments.extend(added);
    if let Some(job) = item.job.as_mut().filter(|_| asks) {
        job.feedback = Some(JobFeedback::Awaited);
    }
    let whole = same_item(&item, new);
    if !adds {
        return Ok((None, whole));
    }
    serde_yaml_ng::to_value(&item)
        .map_err(anyhow::Error::from)
        .and_then(|doc| Ok(crate::items::item_file_text(doc)?))
        .map(|text| (Some(text), whole))
        .map_err(Stop::from)
}

/// Whether both say the same, whatever the order of their comments.
fn same_item(one: &Item, other: &Item) -> bool {
    let plain = |item: &Item| {
        let mut item = item.clone();
        item.comments
            .sort_by(|a, b| (a.date, a.author.id()).cmp(&(b.date, b.author.id())));
        (item.updated, item.updated_by) = Default::default();
        item
    };
    plain(one) == plain(other)
}

struct Log {
    /// The file with the new lines that are allowed, when there are any.
    text: Option<String>,
    /// Lines about commands joy itself denied.
    denied: usize,
    /// Whether anything else was left out.
    foreign: bool,
}

fn log_file(
    path: &str,
    old: Option<&str>,
    new: &[u8],
    base: &str,
    rights: &ItemRights,
    known: &Known,
) -> Result<Log, Stop> {
    let mut log = Log {
        text: None,
        denied: 0,
        foreign: true,
    };
    let Ok(text) = std::str::from_utf8(new) else {
        return Ok(log);
    };
    let new = files::split(text);
    let day = path.split('/').nth(2).unwrap_or_default();
    let started;
    let (branch_line, day_line, mut events) = match old {
        Some(old) => {
            let old = files::split(old);
            let head = (old.header.first(), old.header.get(1));
            let (Some(branch), Some(day)) = head else {
                return Err(anyhow::anyhow!("a log file of the start commit has no head").into());
            };
            if head != (new.header.first(), new.header.get(1))
                || !new.events.starts_with(&old.events)
            {
                return Ok(log);
            }
            (*branch, (*day).to_string(), old.events)
        }
        None => {
            started = format!("branch: {}", serde_json::Value::from(base));
            (started.as_str(), format!("day: {day}"), Vec::new())
        }
    };
    log.foreign = false;
    let mut lines = Vec::new();
    for line in new.events.iter().skip(events.len()) {
        match own_line(line, day, rights, known) {
            Line::Own(line) => lines.push(line),
            Line::Denied => log.denied += 1,
            Line::Foreign => log.foreign = true,
        }
    }
    if !lines.is_empty() {
        events.extend(lines.iter().map(String::as_str));
        log.text = Some(files::render_writer(branch_line, &day_line, &events));
    }
    Ok(log)
}

enum Line {
    Own(String),
    Denied,
    Foreign,
}

fn own_line(line: &str, day: &str, rights: &ItemRights, known: &Known) -> Line {
    if line.len() > LINE {
        return Line::Foreign;
    }
    let Some(fields) = files::parse_fields(line).filter(|fields| fields.len() <= 5) else {
        return Line::Foreign;
    };
    let fields: BTreeMap<String, String> = fields.into_iter().collect();
    let get = |key: &str| fields.get(key).map(String::as_str);
    let (Some(at), Some(target), Some(event), Some(by)) =
        (get("at"), get("target"), get("event"), get("by"))
    else {
        return Line::Foreign;
    };
    let details = get("details");
    let whole = fields.len() == 4 + usize::from(details.is_some());
    match EventType::parse(event) {
        Some(kind) if whole && at.starts_with(day) && actor(by) == rights.member => {
            if kind == EventType::GuardDenied {
                Line::Denied
            } else if known.may_log(rights.job, target) {
                Line::Own(files::writer_line(at, target, event, by, details))
            } else {
                Line::Foreign
            }
        }
        _ => Line::Foreign,
    }
}
