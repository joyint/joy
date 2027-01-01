// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! [`ProjectAccess`] on a checkout: the CLI's and the desktop's own, or the one
//! a server keeps of a project's main branch. Every write asks the guard and is
//! logged like any other joy write. Committing stays with the host.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use sha2::{Digest, Sha256};

use super::project::{
    Comment, Item, Member, Milestone, Patch, ProjectAccess, StatusChange, Written,
};
use super::Error;
use crate::error::JoyError;
use crate::event_log::{log_event_as, read_events, EventType};
use crate::guard::{Action, Guard};
use crate::identity::Identity;
use crate::items;
use crate::merge::{merge_yaml_doc_with, Side};
use crate::milestones;
use crate::model::item::{self, Assignee, ItemType, Priority, Status, Validity};
use crate::model::project::{MemberKind, Project};
use crate::store;
use crate::store_fs;
use crate::when::When;

/// The project at `root` for one plugin.
pub struct CheckoutAccess {
    root: PathBuf,
    plugin: Option<Identity>,
    caller: Option<Identity>,
}

impl CheckoutAccess {
    /// For a plugin that is a member here, acting for a person
    /// ([`crate::auth::plugin::identity`]).
    pub fn new(root: &Path, plugin: Identity) -> Self {
        Self {
            root: root.to_path_buf(),
            plugin: Some(plugin),
            caller: None,
        }
    }

    /// For a plugin that is no member here: it reads and changes nothing.
    pub fn reading(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            plugin: None,
            caller: None,
        }
    }

    /// The same access, asked for by an AI member's session. What either of the
    /// two may not do is refused.
    pub fn called_by(mut self, caller: Identity) -> Self {
        self.caller = Some(caller);
        self
    }

    fn writer(&self) -> Result<Writer<'_>, Error> {
        let Some(plugin) = &self.plugin else {
            return Err(Error::Denied(
                "this plugin is no member of the project, so it changes nothing here".into(),
            ));
        };
        Ok(Writer {
            root: &self.root,
            guard: Guard::load(&self.root).map_err(failed)?,
            project: store::load_project(&self.root).map_err(failed)?,
            plugin,
            caller: self.caller.as_ref(),
            user: plugin.log_user(),
        })
    }
}

impl ProjectAccess for CheckoutAccess {
    fn state_id(&self) -> String {
        let joy = store::joy_dir(&self.root);
        let mut entries = Vec::new();
        for dir in [
            store::ITEMS_DIR,
            store::MILESTONES_DIR,
            crate::member_files::MEMBERS_DIR,
        ] {
            entries.extend(stamps(&joy.join(dir), dir, |name| !name.starts_with('.')));
        }
        entries.extend(stamps(&joy, "", |name| {
            name == store::PROJECT_FILE || name == crate::members_file::MEMBERS_FILE
        }));
        entries.sort();
        let mut hasher = Sha256::new();
        for (name, size, changed) in entries {
            hasher.update(format!("{name}\0{size}\0{changed}\n"));
        }
        hex::encode(hasher.finalize())
    }

    fn items(&self) -> Result<Vec<Item>, Error> {
        Ok(items::load_items(&self.root)
            .map_err(failed)?
            .iter()
            .filter(|item| item.crypt_zone.is_none())
            .map(shown)
            .collect())
    }

    fn encrypted_items(&self) -> Result<Vec<String>, Error> {
        let (items, locked) = items::load_items_with_locked(&self.root).map_err(failed)?;
        Ok(encrypted(&items, locked))
    }

    fn create_item(&self, patch: Patch, changed_by: Option<&str>) -> Result<Item, Error> {
        let writer = self.writer()?;
        let title = patch.title.as_deref().unwrap_or_default().trim();
        if title.is_empty() {
            return Err(Error::Invalid("an item needs a title".into()));
        }
        let Some(kind) = patch.kind.as_deref() else {
            return Err(Error::Invalid("an item needs a kind".into()));
        };
        let kind = kind_of(kind)?;
        let acronym = store::load_acronym(&self.root).map_err(failed)?;
        let id = items::next_id(&self.root, &acronym, title).map_err(failed)?;
        let mut blank = crate::templates::render_item(&kind, &id, title).map_err(failed)?;
        let mut wanted = comparable(&blank);
        lay(&mut wanted, &patch, &writer.project)?;
        writer.check_values(&blank, &mut wanted)?;
        writer.enforce(&Action::create(&kind), &id)?;

        blank.created_by = Some(writer.user.clone().into());
        blank.updated_by = blank.created_by.clone();
        let (made, _) = writer.take_over(&blank, &wanted, true)?;
        items::save_item(&self.root, &made).map_err(failed)?;
        log_event_as(
            &self.root,
            EventType::ItemCreated,
            &id,
            None,
            &writer.user,
        );
        writer.log_moves(&blank, &made, changed_by);
        readable(&self.root, &id).map(|item| shown(&item))
    }

    fn update_item(
        &self,
        id: &str,
        patch: Patch,
        base: Option<Patch>,
        changed_at: Option<&str>,
        changed_by: Option<&str>,
    ) -> Result<Written, Error> {
        let changed_at = changed_at.map(moment).transpose()?;
        let writer = self.writer()?;
        let item = readable(&self.root, id)?;
        let mut wanted = merge(&item, patch, base, changed_at, &writer.project)?;
        writer.check_values(&item, &mut wanted)?;
        let (mut merged, denied) = writer.take_over(&item, &wanted, false)?;
        let denied = denied.into_iter().map(str::to_string).collect();
        if !items::touch_if_changed(&mut merged, &item, &writer.user) {
            return Ok(Written {
                item: shown(&item),
                changed: false,
                denied,
            });
        }
        items::update_item(&self.root, &merged).map_err(failed)?;
        if rest_differs(&item, &merged) {
            log_event_as(
                &self.root,
                EventType::ItemUpdated,
                &item.id,
                None,
                &writer.user,
            );
        }
        writer.log_moves(&item, &merged, changed_by);
        Ok(Written {
            item: shown(&readable(&self.root, &item.id)?),
            changed: true,
            denied,
        })
    }

    fn comments(&self, id: &str) -> Result<Vec<Comment>, Error> {
        Ok(readable(&self.root, id)?
            .comments
            .iter()
            .map(shown_comment)
            .collect())
    }

    fn add_comment(
        &self,
        id: &str,
        text: &str,
        _changed_by: Option<&str>,
    ) -> Result<Comment, Error> {
        if text.trim().is_empty() {
            return Err(Error::Invalid("a comment needs a text".into()));
        }
        let writer = self.writer()?;
        let mut item = readable(&self.root, id)?;
        writer.enforce(&Action::AddComment, &item.id)?;
        let comment = item::Comment {
            author: writer.user.clone().into(),
            date: Utc::now(),
            text: text.to_string(),
            edits: Vec::new(),
        };
        let answer = shown_comment(&comment);
        item.comments.push(comment);
        items::touch_for_comment_change(&mut item, &writer.user);
        items::update_item(&self.root, &item).map_err(failed)?;
        log_event_as(
            &self.root,
            EventType::CommentAdded,
            &item.id,
            None,
            &writer.user,
        );
        Ok(answer)
    }

    fn status_changes(&self, since: &str) -> Result<Vec<StatusChange>, Error> {
        let since = moment(since)?;
        let mut ids = HashMap::new();
        for meta in items::list_item_metadata(&self.root).map_err(failed)? {
            if meta.zone().is_none() {
                if let Some(short) = items::short_form(&meta.id) {
                    ids.insert(short.to_string(), meta.id.clone());
                }
                ids.insert(meta.id.clone(), meta.id);
            }
        }
        let day = since.format("%Y-%m-%d").to_string();
        let mut changes: Vec<StatusChange> =
            read_events(&self.root, Some(&day), None, usize::MAX)
                .map_err(failed)?
                .into_iter()
                .filter(|event| event.event_type == "item.status_changed")
                .filter_map(|event| {
                    let at = event.timestamp.parse::<DateTime<Utc>>().ok()?;
                    let to = event.details.as_deref()?.split(" -> ").nth(1)?;
                    let to: Status = to.split_whitespace().next()?.parse().ok()?;
                    (at >= since).then_some(StatusChange {
                        item: ids.get(&event.target)?.clone(),
                        at: stamp(at),
                        to: to.to_string(),
                    })
                })
                .collect();
        changes.reverse();
        Ok(changes)
    }

    fn milestones(&self) -> Result<Vec<Milestone>, Error> {
        Ok(milestones::load_milestones(&self.root)
            .map_err(failed)?
            .into_iter()
            .map(|milestone| Milestone {
                id: milestone.id,
                title: milestone.title,
                date: milestone.date.map(|date| date.to_string()),
                description: milestone.description,
            })
            .collect())
    }

    fn create_milestone(&self, title: &str) -> Result<String, Error> {
        let title = title.trim();
        if title.is_empty() {
            return Err(Error::Invalid("a milestone needs a title".into()));
        }
        let writer = self.writer()?;
        writer.enforce(&Action::ManageMilestone, "milestone")?;
        let acronym = store::load_acronym(&self.root).map_err(failed)?;
        let id = milestones::next_id(&self.root, &acronym, title).map_err(failed)?;
        let milestone = crate::model::milestone::Milestone::new(id.clone(), title.to_string());
        milestones::save_milestone(&self.root, &milestone).map_err(failed)?;
        log_event_as(
            &self.root,
            EventType::MilestoneCreated,
            &id,
            None,
            &writer.user,
        );
        Ok(id)
    }

    fn members(&self) -> Result<Vec<Member>, Error> {
        let project = store::load_project(&self.root).map_err(failed)?;
        let resolver = crate::member_ref::resolver_for(&self.root);
        Ok(crate::member_ref::views(&project, &resolver)
            .into_iter()
            .map(|view| Member {
                id: view.member_ref,
                name: view.name,
                email: view.address.filter(|_| !view.ai),
            })
            .collect())
    }
}

/// What a write needs: the guard as the project stands now, and who acts.
struct Writer<'a> {
    root: &'a Path,
    guard: Guard,
    project: Project,
    plugin: &'a Identity,
    caller: Option<&'a Identity>,
    user: String,
}

impl Writer<'_> {
    fn enforce(&self, action: &Action, target: &str) -> Result<(), Error> {
        let verdict = match self.caller {
            Some(caller) => self
                .guard
                .check_through(action, target, self.plugin, caller),
            None => self.guard.check_at(action, target, self.plugin),
        };
        verdict
            .enforce(self.root, target, self.plugin)
            .map_err(failed)
    }

    fn allowed(&self, action: &Action, target: &str) -> Result<bool, Error> {
        match self.enforce(action, target) {
            Ok(()) => Ok(true),
            Err(Error::Denied(_)) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn may_move(&self, id: &str, from: &Status, to: &Status) -> Result<bool, Error> {
        let action = Action::ChangeStatus {
            from: from.clone(),
            to: to.clone(),
        };
        self.allowed(&action, id)
    }

    /// Check what `wanted` changes against `item`, and turn the ids it names
    /// into full ones.
    fn check_values(&self, item: &item::Item, wanted: &mut item::Item) -> Result<(), Error> {
        let invalid = |text: String| Err(Error::Invalid(text));
        if wanted.title.is_empty() {
            return invalid("an item needs a title".into());
        }
        if wanted.effort != item.effort && wanted.effort.is_some_and(|e| !(1..=7).contains(&e)) {
            return invalid("an effort is a number from 1 to 7".into());
        }
        if wanted.parent != item.parent {
            if let Some(parent) = wanted.parent.take() {
                let full = self.other_item(&item.id, &parent)?;
                wanted.parent = Some(full);
            }
        }
        if wanted.milestone != item.milestone {
            if let Some(milestone) = wanted.milestone.take() {
                let found = milestones::load_milestone(self.root, &milestone).map_err(|_| {
                    Error::Invalid(format!("{milestone} is no milestone of this project"))
                })?;
                wanted.milestone = Some(found.id);
            }
        }
        for dep in &mut wanted.deps {
            if item.deps.contains(dep) {
                continue;
            }
            *dep = self.other_item(&item.id, dep)?;
            let cycle = items::detect_cycle(self.root, &item.id, dep).map_err(failed)?;
            if let Some(cycle) = cycle {
                return invalid(format!("circular dependency: {}", cycle.join(" -> ")));
            }
        }
        for assignee in &mut wanted.assignees {
            if item.assignees.iter().any(|a| a.member == assignee.member) {
                continue;
            }
            let member = self
                .project
                .assignee(assignee.member.id())
                .map_err(Error::Invalid)?;
            assignee.member = member.into();
        }
        Ok(())
    }

    fn other_item(&self, id: &str, named: &str) -> Result<String, Error> {
        match readable(self.root, named) {
            Ok(other) if other.id != id => Ok(other.id),
            Ok(_) => Err(Error::Invalid(format!("{id} cannot refer to itself"))),
            Err(_) => Err(Error::Invalid(format!(
                "{named} is no item of this project"
            ))),
        }
    }

    /// `item` with what `wanted` changes, as far as the guard lets it, and the
    /// names of the fields it refused.
    fn take_over(
        &self,
        item: &item::Item,
        wanted: &item::Item,
        creating: bool,
    ) -> Result<(item::Item, Vec<&'static str>), Error> {
        let before = comparable(item);
        let mut next = item.clone();
        let mut denied = Vec::new();
        let plain = plain_differences(&before, wanted);
        let other_kind = wanted.item_type != before.item_type;
        let other_validity = wanted.validity != before.validity;
        let may_update = creating
            || (plain.is_empty() && !other_kind && !other_validity)
            || self.allowed(&Action::UpdateItem, &item.id)?;

        if !may_update {
            denied.extend(plain);
        } else if !plain.is_empty() {
            take_plain(&mut next, wanted);
        }
        if other_kind {
            if may_update && self.allowed(&Action::create(&wanted.item_type), &item.id)? {
                next.item_type = wanted.item_type.clone();
            } else {
                denied.push("kind");
            }
        }
        if other_validity {
            let mut decided = next.clone();
            let followed = decided.set_validity(wanted.validity);
            let may = may_update
                && match &followed {
                    Some((from, to)) => self.may_move(&item.id, from, to)?,
                    None => true,
                };
            if may {
                next = decided;
            } else {
                denied.push("validity");
            }
        }
        if wanted.status != before.status && wanted.status != next.status {
            if self.may_move(&item.id, &next.status, &wanted.status)? {
                next.set_status(wanted.status.clone());
            } else {
                denied.push("status");
            }
        }
        if wanted.assignees != before.assignees {
            if self.allowed(&Action::AssignItem, &item.id)? {
                next.assignees = wanted.assignees.clone();
            } else {
                denied.push("assignees");
            }
        }
        Ok((next, denied))
    }

    /// Log the status and the assignments that differ. A person of the project
    /// who made the change in the other tool is named with the status.
    fn log_moves(&self, before: &item::Item, after: &item::Item, changed_by: Option<&str>) {
        if before.status != after.status {
            let by = changed_by
                .and_then(|name| self.project.member_key(name))
                .filter(|key| self.project.kind_of(key) == MemberKind::Person)
                .map(|key| format!(" (by {key})"))
                .unwrap_or_default();
            self.log(
                EventType::ItemStatusChanged,
                &after.id,
                &format!("{} -> {}{by}", before.status, after.status),
            );
        }
        for (kind, here, there) in [
            (EventType::ItemAssigned, after, before),
            (EventType::ItemUnassigned, before, after),
        ] {
            for assignee in &here.assignees {
                if !there.assignees.iter().any(|a| a.member == assignee.member) {
                    self.log(kind, &after.id, assignee.member.id());
                }
            }
        }
    }

    fn log(&self, kind: EventType, id: &str, details: &str) {
        log_event_as(self.root, kind, id, Some(details), &self.user);
    }
}

/// The fields of an item that are changed by nothing but an update.
macro_rules! plain_fields {
    ($($name:literal $field:ident),* $(,)?) => {
        fn plain_differences(a: &item::Item, b: &item::Item) -> Vec<&'static str> {
            let mut names = Vec::new();
            $(if a.$field != b.$field {
                names.push($name);
            })*
            names
        }

        fn take_plain(to: &mut item::Item, from: &item::Item) {
            $(to.$field.clone_from(&from.$field);)*
        }
    };
}

plain_fields! {
    "title" title,
    "description" description,
    "priority" priority,
    "parent" parent,
    "milestone" milestone,
    "deps" deps,
    "tags" tags,
    "effort" effort,
    "version" version,
    "start" from,
    "until" until,
}

fn rest_differs(a: &item::Item, b: &item::Item) -> bool {
    !plain_differences(a, b).is_empty() || a.item_type != b.item_type || a.validity != b.validity
}

/// The item as a plugin is shown it, so that a value it sends back unchanged
/// compares equal.
fn comparable(item: &item::Item) -> item::Item {
    let mut item = item.clone();
    item.validity = item.effective_validity();
    item.description = item.description.filter(|text| !text.is_empty());
    item
}

/// Joy's own item merge: the values of `base` and then `patch` against the item
/// as it stands. A field that is missing in a given base stays as the project
/// has it. Where both sides changed the same field, the later change wins.
fn merge(
    item: &item::Item,
    mut patch: Patch,
    base: Option<Patch>,
    changed_at: Option<DateTime<Utc>>,
    project: &Project,
) -> Result<item::Item, Error> {
    let ours = comparable(item);
    let mut agreed = ours.clone();
    if let Some(base) = base {
        keep_known(&mut patch, &base);
        lay(&mut agreed, &base, project)?;
    }
    let mut theirs = agreed.clone();
    lay(&mut theirs, &patch, project)?;
    let newer = if changed_at.unwrap_or_else(Utc::now) > item.updated {
        Side::Theirs
    } else {
        Side::Ours
    };
    let merged = merge_yaml_doc_with(
        &document(&agreed)?,
        &document(&ours)?,
        &document(&theirs)?,
        Some(newer),
    )
    .map_err(failed)?;
    serde_yaml_ng::from_str(&merged).map_err(|error| failed(error.into()))
}

/// Drop what `patch` says about fields that `base` does not know.
fn keep_known(patch: &mut Patch, base: &Patch) {
    macro_rules! keep {
        ($($field:ident),* $(,)?) => {
            $(if base.$field.is_none() {
                patch.$field = None;
            })*
        };
    }
    keep!(
        kind,
        title,
        description,
        status,
        priority,
        parent,
        milestone,
        assignees,
        deps,
        tags,
        effort,
        version,
        start,
        until,
        validity,
    );
}

/// The item as a document without its last change, which the merge is told
/// apart from it.
fn document(item: &item::Item) -> Result<String, Error> {
    let mut value = serde_yaml_ng::to_value(item).map_err(|error| failed(error.into()))?;
    if let serde_yaml_ng::Value::Mapping(fields) = &mut value {
        fields.remove("updated");
        fields.remove("updated_by");
    }
    serde_yaml_ng::to_string(&value).map_err(|error| failed(error.into()))
}

/// Put the values of `patch` into `item`.
fn lay(item: &mut item::Item, patch: &Patch, project: &Project) -> Result<(), Error> {
    if let Some(kind) = &patch.kind {
        item.item_type = kind_of(kind)?;
    }
    if let Some(title) = &patch.title {
        item.title = title.trim().to_string();
    }
    if let Some(description) = &patch.description {
        item.description = description.clone().filter(|text| !text.is_empty());
    }
    if let Some(status) = &patch.status {
        item.status = status.parse::<Status>().map_err(Error::Invalid)?;
    }
    if let Some(priority) = &patch.priority {
        item.priority = priority.parse::<Priority>().map_err(Error::Invalid)?;
    }
    if let Some(parent) = &patch.parent {
        item.parent = filled(parent);
    }
    if let Some(milestone) = &patch.milestone {
        item.milestone = filled(milestone);
    }
    if let Some(assignees) = &patch.assignees {
        let had = std::mem::take(&mut item.assignees);
        item.assignees = list(assignees)
            .into_iter()
            .map(|name| {
                let key = project.member_key(&name).unwrap_or(name);
                had.iter()
                    .find(|assignee| assignee.member.id() == key)
                    .cloned()
                    .unwrap_or_else(|| Assignee {
                        member: key.into(),
                        capabilities: Vec::new(),
                    })
            })
            .collect();
    }
    if let Some(deps) = &patch.deps {
        item.deps = list(deps);
    }
    if let Some(tags) = &patch.tags {
        item.tags = list(tags);
    }
    if let Some(effort) = &patch.effort {
        item.effort = *effort;
    }
    if let Some(version) = &patch.version {
        item.version = filled(version);
    }
    if let Some(start) = &patch.start {
        item.from = filled(start).as_deref().map(day_or_moment).transpose()?;
    }
    if let Some(until) = &patch.until {
        item.until = filled(until).as_deref().map(day_or_moment).transpose()?;
    }
    if let Some(validity) = &patch.validity {
        item.validity = filled(validity)
            .map(|validity| validity.parse::<Validity>())
            .transpose()
            .map_err(Error::Invalid)?;
    }
    Ok(())
}

fn filled(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn list(values: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in values.iter().map(|value| value.trim()) {
        if !value.is_empty() && !out.iter().any(|seen| seen == value) {
            out.push(value.to_string());
        }
    }
    out
}

fn kind_of(kind: &str) -> Result<ItemType, Error> {
    match kind.parse::<ItemType>().map_err(Error::Invalid)? {
        ItemType::Job => Err(Error::Invalid("a plugin has nothing to do with jobs".into())),
        kind => Ok(kind),
    }
}

fn day_or_moment(value: &str) -> Result<When, Error> {
    if let Ok(day) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        return Ok(When::Date(day));
    }
    moment(value).map(When::DateTime)
}

fn moment(value: &str) -> Result<DateTime<Utc>, Error> {
    DateTime::parse_from_rfc3339(value)
        .map(|at| at.with_timezone(&Utc))
        .map_err(|_| Error::Invalid(format!("{value} is no time a plugin can give")))
}

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

fn shown(item: &item::Item) -> Item {
    let when = |when: &When| match when {
        When::Date(day) => day.to_string(),
        When::DateTime(at) => stamp(*at),
    };
    let item = comparable(item);
    Item {
        kind: item.item_type.to_string(),
        status: item.status.to_string(),
        priority: item.priority.to_string(),
        assignees: item
            .assignees
            .iter()
            .map(|assignee| assignee.member.id().to_string())
            .collect(),
        start: item.from.as_ref().map(when),
        until: item.until.as_ref().map(when),
        validity: item.validity.map(|validity| validity.to_string()),
        created: stamp(item.created),
        updated: stamp(item.updated),
        id: item.id,
        title: item.title,
        description: item.description,
        parent: item.parent,
        milestone: item.milestone,
        deps: item.deps,
        tags: item.tags,
        effort: item.effort,
        version: item.version,
    }
}

fn shown_comment(comment: &item::Comment) -> Comment {
    let created = stamp(comment.date);
    let by = comment.author.id();
    let mut hasher = Sha256::new();
    hasher.update(format!("{by}\n{created}"));
    Comment {
        id: hex::encode(&hasher.finalize()[..16]),
        author: by.split_whitespace().next().map(str::to_string),
        created,
        text: comment.text.clone(),
    }
}

/// The ids of the items in a zone, whether their key is here or not.
fn encrypted(items: &[item::Item], locked: Vec<items::LockedItem>) -> Vec<String> {
    let mut ids: Vec<String> = items
        .iter()
        .filter(|item| item.crypt_zone.is_some())
        .map(|item| item.id.clone())
        .chain(locked.into_iter().map(|item| item.id))
        .collect();
    ids.sort();
    ids
}

/// The item `id`, where a plugin may see it: no job and nothing encrypted.
fn readable(root: &Path, id: &str) -> Result<item::Item, Error> {
    let missing = || Error::NotFound(format!("item not found: {id}"));
    if items::is_job_id(id) {
        return Err(missing());
    }
    match items::load_item(root, id) {
        Ok(item) if item.crypt_zone.is_none() => Ok(item),
        Ok(_) | Err(JoyError::ZoneAccessDenied { .. }) => Err(missing()),
        Err(error) => Err(failed(error)),
    }
}

fn failed(error: JoyError) -> Error {
    match error {
        JoyError::GuardDenied(reason) => Error::Denied(reason),
        JoyError::ItemNotFound(_) | JoyError::MilestoneNotFound(_) => {
            Error::NotFound(error.to_string())
        }
        JoyError::UnknownActingMember | JoyError::AuthFailed(_) => {
            Error::NeedsSignIn(error.to_string())
        }
        other => Error::Failed(other.to_string()),
    }
}

/// Name, size and time of change of the files in `dir` that `counts` takes.
fn stamps(dir: &Path, named: &str, counts: impl Fn(&str) -> bool) -> Vec<(String, u64, u128)> {
    let Ok(entries) = store_fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !counts(&name) {
                return None;
            }
            let about = entry.metadata().ok()?;
            let changed = about
                .modified()
                .ok()
                .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_nanos());
            Some((format!("{named}/{name}"), about.len(), changed))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_are_the_items_of_a_zone_with_and_without_its_key() {
        let item = |id: &str, zone: Option<&str>| {
            let mut item = item::Item::new(
                id.into(),
                "A".into(),
                ItemType::Task,
                Priority::Medium,
                vec![],
            );
            item.crypt_zone = zone.map(str::to_string);
            item
        };
        let items = [item("SH-0003-CC", Some("team")), item("SH-0001-AA", None)];
        let locked = items::LockedItem {
            id: "SH-0002-BB".into(),
            zone: "board".into(),
        };
        assert_eq!(encrypted(&items, vec![locked]), ["SH-0002-BB", "SH-0003-CC"]);
        assert!(encrypted(&items[1..], Vec::new()).is_empty());
    }
}
