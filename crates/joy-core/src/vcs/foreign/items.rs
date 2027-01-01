// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Which item changes of a job's copy are taken.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::Path;

use git2::{ObjectType, Oid, Repository, Tree};

use super::place::{unreadable_at, Budget, Dir, Kind};
use super::tree::is_blob;
use super::{git, ItemRights, Stop};
use crate::event_log::{files, EventType};
use crate::model::item::{Comment, Item, ItemType, JobFeedback};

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
}

fn refused(path: &str, why: &str) -> Stop {
    Stop::refused(Some(Path::new(path)), why)
}

pub(super) fn accept(
    repo: &Repository,
    joywork: &Dir,
    start: &Tree<'_>,
    base: &str,
    rights: &ItemRights,
) -> Result<Accepted, Stop> {
    for (rule, _) in crate::init::GITIGNORE_BASE_ENTRIES {
        repo.add_ignore_rule(rule).map_err(git)?;
    }
    let old = match start.get_name(".joy") {
        Some(entry) => repo.find_tree(entry.id()).map_err(git)?,
        None => return Err(anyhow::anyhow!("the start commit has no .joy").into()),
    };
    let joy = joywork
        .dir(OsStr::new(".joy"))
        .map_err(|e| unreadable_at(Some(Path::new(".joy")), e))?;
    let mut changes = Vec::new();
    compare(
        repo,
        &joy,
        ".joy",
        Some(&old),
        0,
        &mut Budget::new(),
        &mut changes,
    )?;

    let known = Known::read(repo, &old, rights)?;
    let mut accepted = Accepted {
        files: BTreeMap::new(),
        denied: 0,
    };
    let mut written: BTreeMap<String, String> = BTreeMap::new();
    let mut gone = Vec::new();
    for change in changes {
        let path = change.path;
        let Some(new) = change.new else {
            gone.push(path);
            continue;
        };
        if files::is_writer_path(&path) {
            let old = change.old.map(|id| text_of(repo, id)).transpose()?;
            let (text, denied) = log_file(&path, old.as_deref(), &new, base, rights, &known)?;
            accepted.denied += denied;
            if let Some(text) = text {
                accepted.files.insert(path, Some(text.into_bytes()));
            }
            continue;
        }
        let id = if is_item_file(&path, "items") {
            let id = known.scope_item(&path, &new)?;
            accepted.files.insert(path.clone(), Some(new));
            id
        } else if is_item_file(&path, "jobs") {
            let item = parsed(&path, &new)?;
            if item.id != rights.job {
                return Err(refused(&path, "is no file of this job"));
            }
            let (own, id) = known
                .job
                .as_ref()
                .ok_or_else(|| refused(&path, "is no file the job started with"))?;
            if let Some(text) = own_job(&text_of(repo, *id)?, &item, rights.member)? {
                accepted.files.insert(own.clone(), Some(text.into_bytes()));
            }
            item.id
        } else {
            return Err(refused(&path, "is no file a job may change"));
        };
        if written.insert(id, path.clone()).is_some() {
            return Err(refused(&path, "is a second file of the same item"));
        }
    }
    for (id, path) in &written {
        let before = known.paths.get(id);
        if before.is_some_and(|b| b != path && !gone.contains(b)) {
            return Err(refused(path, "is a second file of the same item"));
        }
    }
    for path in gone {
        let moved = known
            .paths
            .iter()
            .any(|(id, p)| *p == path && written.contains_key(id));
        if !moved {
            return Err(refused(&path, "was deleted"));
        }
        if known.job.as_ref().is_none_or(|(own, _)| *own != path) {
            accepted.files.entry(path).or_insert(None);
        }
    }
    Ok(accepted)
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

fn parsed(path: &str, bytes: &[u8]) -> Result<Item, Stop> {
    let text = std::str::from_utf8(bytes).map_err(|_| refused(path, "is no text"))?;
    serde_yaml_ng::from_str(text).map_err(|_| refused(path, "is no item file"))
}

/// The differences between a directory and the tree it started as. Links,
/// devices and the like count as a difference unless git ignores them.
fn compare(
    repo: &Repository,
    dir: &Dir,
    at: &str,
    old: Option<&Tree<'_>>,
    depth: usize,
    budget: &mut Budget,
    changes: &mut Vec<Change>,
) -> Result<(), Stop> {
    if depth > DEPTH {
        return Err(refused(at, "is nested too deep"));
    }
    let mut seen = BTreeSet::new();
    for name in dir.names(budget)? {
        let Some(text) = name.to_str() else {
            return Err(refused(at, "holds a name that is no text"));
        };
        let path = format!("{at}/{text}");
        let before = old.and_then(|t| t.get_name(text));
        let kind = dir
            .kind(&name)
            .map_err(|e| unreadable_at(Some(Path::new(&path)), e))?;
        if before.is_none() {
            let asked = match kind {
                Kind::Dir => format!("{path}/"),
                _ => path.clone(),
            };
            if repo.is_path_ignored(Path::new(&asked)).map_err(git)? {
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
                    .map(|b| repo.find_tree(b.id()))
                    .transpose()
                    .map_err(git)?;
                let inner = dir
                    .dir(&name)
                    .map_err(|e| unreadable_at(Some(Path::new(&path)), e))?;
                compare(
                    repo,
                    &inner,
                    &path,
                    below.as_ref(),
                    depth + 1,
                    budget,
                    changes,
                )?;
            }
            Kind::File { .. } if before.is_none() || blob.is_some() => {
                let fault = |e| unreadable_at(Some(Path::new(&path)), e);
                let (file, len) = dir.file(&name).map_err(fault)?;
                budget.bytes(len)?;
                let same = match blob {
                    Some(id) => is_blob(repo, id, file, len)?,
                    None => false,
                };
                if !same {
                    changes.push(Change {
                        new: Some(dir.read(&name, FILE).map_err(fault)?),
                        old: blob,
                        path: path.clone(),
                    });
                }
            }
            _ => return Err(refused(&path, "is no regular file")),
        }
        seen.insert(text.to_string());
    }
    for entry in old.into_iter().flat_map(|t| t.iter()) {
        let name = entry.name().unwrap_or_default();
        if !seen.contains(name) {
            let path = format!("{at}/{name}");
            if entry.kind() != Some(ObjectType::Blob) {
                return Err(refused(&path, "was deleted"));
            }
            changes.push(Change {
                path,
                old: Some(entry.id()),
                new: None,
            });
        }
    }
    Ok(())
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
            let Ok(item) = parsed(&path, blob.content()) else {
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
            if parsed(&path, blob.content()).is_ok_and(|item| item.id == rights.job) {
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

    /// The id of an allowed item whose new content `bytes` is.
    fn scope_item(&self, path: &str, bytes: &[u8]) -> Result<String, Stop> {
        let name = path.rsplit('/').next().unwrap_or_default();
        let foreign = || refused(path, "is no item of this job");
        if joy_crypt::zone::looks_like_blob(bytes) {
            return self
                .allowed
                .iter()
                .find(|id| names_id(name, id) && self.paths.contains_key(*id))
                .cloned()
                .ok_or_else(foreign);
        }
        let item = parsed(path, bytes)?;
        let was = self.paths.iter().find(|(_, p)| *p == path);
        let fits = item.item_type != ItemType::Job
            && names_id(name, &item.id)
            && self.allowed.contains(&item.id)
            && self.paths.contains_key(&item.id)
            && was.is_none_or(|(id, _)| *id == item.id);
        if fits {
            Ok(item.id)
        } else {
            Err(foreign())
        }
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
/// its own, and that an answer is awaited.
fn own_job(old: &str, new: &Item, member: &str) -> Result<Option<String>, Stop> {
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
    if added.is_empty() && !asks {
        return Ok(None);
    }
    item.comments.extend(added);
    if let Some(job) = item.job.as_mut().filter(|_| asks) {
        job.feedback = Some(JobFeedback::Awaited);
    }
    serde_yaml_ng::to_value(&item)
        .map_err(anyhow::Error::from)
        .and_then(|doc| Ok(crate::items::item_file_text(doc)?))
        .map(Some)
        .map_err(Stop::from)
}

/// A writer file with the new lines that are allowed, written anew, and how
/// many denied commands were left out.
fn log_file(
    path: &str,
    old: Option<&str>,
    new: &[u8],
    base: &str,
    rights: &ItemRights,
    known: &Known,
) -> Result<(Option<String>, usize), Stop> {
    let text = std::str::from_utf8(new).map_err(|_| refused(path, "is no text"))?;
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
                return Err(refused(path, "has an old line that changed"));
            }
            (*branch, (*day).to_string(), old.events)
        }
        None => {
            started = format!("branch: {}", serde_json::Value::from(base));
            (started.as_str(), format!("day: {day}"), Vec::new())
        }
    };
    let before = events.len();
    let mut denied = 0;
    let mut lines = Vec::new();
    for line in new.events.iter().skip(before) {
        if line.len() > LINE {
            return Err(refused(path, "has a line that is too long"));
        }
        let fields: BTreeMap<String, String> = files::parse_fields(line)
            .filter(|fields| fields.len() <= 5)
            .map(|fields| fields.into_iter().collect())
            .ok_or_else(|| refused(path, "has a line joy does not write"))?;
        let get = |key: &str| fields.get(key).map(String::as_str);
        let (Some(at), Some(target), Some(event), Some(by)) =
            (get("at"), get("target"), get("event"), get("by"))
        else {
            return Err(refused(path, "has a line joy does not write"));
        };
        let details = get("details");
        let whole = fields.len() == 4 + usize::from(details.is_some());
        let Some(kind) = EventType::parse(event).filter(|_| whole && at.starts_with(day)) else {
            return Err(refused(path, "has a line joy does not write"));
        };
        if actor(by) != rights.member {
            return Err(refused(path, "has a line of another member"));
        }
        if kind == EventType::GuardDenied {
            denied += 1;
            continue;
        }
        if !known.may_log(rights.job, target) {
            return Err(refused(path, "has a line about something else"));
        }
        lines.push(files::writer_line(at, target, event, by, details));
    }
    if lines.is_empty() {
        return Ok((None, denied));
    }
    events.extend(lines.iter().map(String::as_str));
    let text = files::render_writer(branch_line, &day_line, &events);
    Ok((Some(text), denied))
}
