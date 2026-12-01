// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A saved board as its file holds it, and the rules it keeps (JOY-02E8-AC,
//! ADR JI-01AA-CE). Reading, writing and finding boards is
//! [`crate::boards`], as [`crate::milestones`] is for a milestone.
//!
//! A saved board is a board of step 1 that a person set up: one file
//! under `.joy/config/boards/`, named by ID and the slug of its title the
//! way item files are. The file holds the ID, the title, the definition
//! (group, groups, pinned filter, list), the IDs of the members it
//! belongs to, and `everyone`.
//!
//! Who reads and who writes is decided here, so the CLI and the platform
//! get the same answer: a board is read by its members and, with
//! `everyone`, by all; it is written by its members; `everyone` is set
//! and cleared by a member who also holds the manage capability.
//!
//! A member is listed by the member ID of the member file
//! ([`crate::model::project::Member::file_id`]), never by address, and so
//! are the members a pinned filter or an assignee board names: the file
//! holds IDs, [`SavedBoard::to_board`] turns them back into the keys the
//! items carry.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::board::{self, Board, Direction, GroupBy, Nesting};
use crate::error::JoyError;
use crate::filter::{FilterSpec, MemberFilter, Span};
use crate::model::item::{slugify, Capability, ItemType, Priority, Status};
use crate::model::project::{MemberKind, Project};

/// The kind letters in a board's ID, as `JAPP-BD-01-7C`.
pub const KIND: &str = "BD";

/// The refusal for a caller without a member ID.
pub(crate) fn no_member_id() -> JoyError {
    JoyError::Other(
        "this project keeps no member IDs yet, so a board has nobody to belong to".into(),
    )
}

fn needs_manage() -> JoyError {
    JoyError::GuardDenied("setting or clearing everyone needs the manage capability".into())
}

fn last_member() -> JoyError {
    JoyError::Other("the last member cannot be removed: remove the board instead".into())
}

/// The refusal for a group value that does not fit the attribute.
pub(crate) fn unknown_group(group: GroupBy, value: &str, allowed: &str) -> JoyError {
    JoyError::Other(format!("{value} is not a {group} (use: {allowed})"))
}

/// The stored form of a pinned filter: only what is set is written.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoredFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, rename = "type", skip_serializing_if = "Vec::is_empty")]
    pub item_type: Vec<ItemType>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status: Vec<Status>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub priority: Vec<Priority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<StoredMembers>,
    /// Created in this span. A duration stays a duration, read on the
    /// day the board is shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<Span>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<Span>,
    /// The item's `from` falls in this span (JOY-02E9-C5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Span>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Span>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub blocked: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub jobs: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The member part of a stored filter: the members named, nobody, or
/// anybody.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StoredMembers {
    Named(Vec<String>),
    Keyword(MembersKeyword),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MembersKeyword {
    /// Only items nobody is assigned to.
    Unassigned,
    /// Only items somebody is assigned to.
    Assigned,
}

impl StoredFilter {
    /// What `spec` fixes. The `all` flag is not stored: a board always
    /// takes closed and deferred items in and shows what its groups say.
    pub fn from_spec(spec: &FilterSpec) -> Self {
        StoredFilter {
            parent: spec.parent.clone(),
            item_type: spec.item_type.clone(),
            status: spec.status.clone(),
            priority: spec.priority.clone(),
            milestone: spec.milestone.clone(),
            tag: spec.tag.clone(),
            version: spec.version.clone(),
            assignee: match &spec.members {
                MemberFilter::Any => None,
                MemberFilter::Specific(ids) => Some(StoredMembers::Named(ids.clone())),
                MemberFilter::Unassigned => {
                    Some(StoredMembers::Keyword(MembersKeyword::Unassigned))
                }
                MemberFilter::AnyAssigned => Some(StoredMembers::Keyword(MembersKeyword::Assigned)),
            },
            created: spec.created.clone(),
            updated: spec.updated.clone(),
            from: spec.from.clone(),
            until: spec.until.clone(),
            blocked: spec.blocked,
            jobs: spec.jobs,
        }
    }

    /// The filter as the board pins it: closed and deferred items let
    /// through, everything else as stored.
    pub fn to_spec(&self) -> FilterSpec {
        FilterSpec {
            parent: self.parent.clone(),
            item_type: self.item_type.clone(),
            status: self.status.clone(),
            priority: self.priority.clone(),
            milestone: self.milestone.clone(),
            tag: self.tag.clone(),
            version: self.version.clone(),
            members: match &self.assignee {
                None => MemberFilter::Any,
                Some(StoredMembers::Named(ids)) if ids.is_empty() => MemberFilter::Any,
                Some(StoredMembers::Named(ids)) => MemberFilter::Specific(ids.clone()),
                Some(StoredMembers::Keyword(MembersKeyword::Unassigned)) => {
                    MemberFilter::Unassigned
                }
                Some(StoredMembers::Keyword(MembersKeyword::Assigned)) => MemberFilter::AnyAssigned,
            },
            created: self.created.clone(),
            updated: self.updated.clone(),
            from: self.from.clone(),
            until: self.until.clone(),
            blocked: self.blocked,
            jobs: self.jobs,
            all: true,
        }
    }

    /// The same filter with the members it names as member IDs, for the
    /// file. A name the project does not know is refused.
    pub fn with_member_ids(mut self, project: &Project) -> Result<Self, String> {
        if let Some(StoredMembers::Named(list)) = &self.assignee {
            self.assignee = Some(StoredMembers::Named(crate::boards::ids_of(project, list)?));
        }
        Ok(self)
    }

    /// The same filter with the members it names as the keys items
    /// carry, for drawing.
    pub fn with_member_keys(&self, project: &Project) -> Self {
        let mut out = self.clone();
        if let Some(StoredMembers::Named(list)) = &self.assignee {
            out.assignee = Some(StoredMembers::Named(crate::boards::keys_of_ids(
                project, list,
            )));
        }
        out
    }

    /// Take back what `other` names: the counterpart of [`Self::pin`].
    /// Each value it names has to be pinned; when one is not, nothing is
    /// changed and the one that is not pinned is named.
    pub fn unpin(&mut self, other: &StoredFilter) -> Result<(), String> {
        let mut next = self.clone();
        fn one<T: PartialEq + std::fmt::Display>(
            have: &mut Option<T>,
            give: &Option<T>,
        ) -> Result<(), String> {
            if let Some(v) = give {
                if have.as_ref() != Some(v) {
                    return Err(format!("{v} is not pinned"));
                }
                *have = None;
            }
            Ok(())
        }
        fn many<T: PartialEq + std::fmt::Display>(
            have: &mut Vec<T>,
            give: &[T],
        ) -> Result<(), String> {
            for v in give {
                if !have.contains(v) {
                    return Err(format!("{v} is not pinned"));
                }
                have.retain(|h| h != v);
            }
            Ok(())
        }
        one(&mut next.parent, &other.parent)?;
        many(&mut next.item_type, &other.item_type)?;
        many(&mut next.status, &other.status)?;
        many(&mut next.priority, &other.priority)?;
        one(&mut next.milestone, &other.milestone)?;
        one(&mut next.tag, &other.tag)?;
        one(&mut next.version, &other.version)?;
        one(&mut next.created, &other.created)?;
        one(&mut next.updated, &other.updated)?;
        one(&mut next.from, &other.from)?;
        one(&mut next.until, &other.until)?;
        match (&mut next.assignee, &other.assignee) {
            (_, None) => {}
            (Some(StoredMembers::Named(have)), Some(StoredMembers::Named(give))) => {
                for v in give {
                    if !have.contains(v) {
                        // a member, named through the resolver
                        return Err(format!(
                            "{} is not pinned",
                            crate::member_ref::resolve_str(v)
                        ));
                    }
                    have.retain(|h| h != v);
                }
                if have.is_empty() {
                    next.assignee = None;
                }
            }
            (Some(have), Some(give)) if have == give => next.assignee = None,
            (_, Some(_)) => return Err("that members filter is not pinned".to_string()),
        }
        for (have, give, name) in [
            (&mut next.blocked, other.blocked, "blocked"),
            (&mut next.jobs, other.jobs, "jobs"),
        ] {
            if give {
                if !*have {
                    return Err(format!("{name} is not pinned"));
                }
                *have = false;
            }
        }
        *self = next;
        Ok(())
    }

    /// What is pinned, as the filter options that would pin it. `name_of`
    /// gives the name a member is shown by.
    pub fn describe(&self, name_of: &dyn Fn(&str) -> String) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(v) = &self.parent {
            parts.push(format!("--parent {v}"));
        }
        let csv = |list: Vec<String>| list.join(",");
        if !self.item_type.is_empty() {
            parts.push(format!(
                "--type {}",
                csv(self.item_type.iter().map(|t| t.to_string()).collect())
            ));
        }
        if !self.status.is_empty() {
            parts.push(format!(
                "--status {}",
                csv(self.status.iter().map(|t| t.to_string()).collect())
            ));
        }
        if !self.priority.is_empty() {
            parts.push(format!(
                "--priority {}",
                csv(self.priority.iter().map(|t| t.to_string()).collect())
            ));
        }
        if let Some(v) = &self.milestone {
            parts.push(format!("--milestone {v}"));
        }
        if let Some(v) = &self.tag {
            parts.push(format!("--tag {v}"));
        }
        if let Some(v) = &self.version {
            parts.push(format!("--version {v}"));
        }
        match &self.assignee {
            None => {}
            Some(StoredMembers::Named(list)) => parts.push(format!(
                "--members {}",
                csv(list.iter().map(|id| name_of(id)).collect())
            )),
            Some(StoredMembers::Keyword(MembersKeyword::Unassigned)) => {
                parts.push("--members none".to_string())
            }
            Some(StoredMembers::Keyword(MembersKeyword::Assigned)) => {
                parts.push("--members *".to_string())
            }
        }
        if let Some(v) = &self.created {
            parts.push(format!("--created {v}"));
        }
        if let Some(v) = &self.updated {
            parts.push(format!("--updated {v}"));
        }
        if let Some(v) = &self.from {
            parts.push(format!("--from {v}"));
        }
        if let Some(v) = &self.until {
            parts.push(format!("--until {v}"));
        }
        if self.blocked {
            parts.push("--blocked".to_string());
        }
        parts.join(" ")
    }

    /// True if nothing is pinned.
    pub fn is_empty(&self) -> bool {
        *self == StoredFilter::default()
    }

    /// Pin what `other` sets: each value it sets replaces the one stored
    /// for the same option, every option it leaves unset stays as it was.
    pub fn pin(&mut self, other: &StoredFilter) {
        if other.parent.is_some() {
            self.parent = other.parent.clone();
        }
        if !other.item_type.is_empty() {
            self.item_type = other.item_type.clone();
        }
        if !other.status.is_empty() {
            self.status = other.status.clone();
        }
        if !other.priority.is_empty() {
            self.priority = other.priority.clone();
        }
        if other.milestone.is_some() {
            self.milestone = other.milestone.clone();
        }
        if other.tag.is_some() {
            self.tag = other.tag.clone();
        }
        if other.version.is_some() {
            self.version = other.version.clone();
        }
        if other.assignee.is_some() {
            self.assignee = other.assignee.clone();
        }
        if other.created.is_some() {
            self.created = other.created.clone();
        }
        if other.updated.is_some() {
            self.updated = other.updated.clone();
        }
        if other.from.is_some() {
            self.from = other.from.clone();
        }
        if other.until.is_some() {
            self.until = other.until.clone();
        }
        self.blocked |= other.blocked;
        self.jobs |= other.jobs;
    }
}

/// A saved board, as its file holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedBoard {
    pub id: String,
    pub title: String,
    /// What the groups are formed by.
    pub group: GroupBy,
    /// The groups shown, in order. Empty shows every value of the group.
    /// On an assignee board they are member IDs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    #[serde(default, skip_serializing_if = "StoredFilter::is_empty")]
    pub filter: StoredFilter,
    /// Groups below each other (the list) instead of side by side (the
    /// tiles).
    #[serde(default)]
    pub list: bool,
    /// Member IDs of the members the board belongs to.
    pub members: Vec<String>,
    /// Shown to all members of the project.
    #[serde(default, skip_serializing_if = "is_false")]
    pub everyone: bool,
    /// When the board was made, as an item says it.
    pub created: DateTime<Utc>,
    /// By whom: a member ID, like the members.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
}

/// Who is asking: their member ID and whether they hold manage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Viewer {
    /// The member ID of the caller. None: the caller is no member of the
    /// project, or the project keeps no member IDs.
    pub member_id: Option<String>,
    /// The caller holds the manage capability. An AI member never does.
    pub manage: bool,
}

impl Viewer {
    /// The viewer behind the member key `member_key` (the at-rest key of
    /// the acting member, as `Identity::member` carries it).
    pub fn of(project: &Project, member_key: &str) -> Viewer {
        match project.member_by_key(member_key) {
            Some(member) => Viewer {
                member_id: member.file_id.clone(),
                manage: member.kind != MemberKind::Ai && member.has_capability(&Capability::Manage),
            },
            None => Viewer::default(),
        }
    }
}

/// What the caller makes of a new board.
#[derive(Debug, Clone)]
pub struct NewBoard {
    pub title: String,
    pub group: GroupBy,
    pub groups: Vec<String>,
    pub filter: StoredFilter,
    pub list: bool,
    pub everyone: bool,
    /// Who the board is shared with (member IDs, people only). None: the
    /// caller alone.
    pub members: Option<Vec<String>>,
}

impl SavedBoard {
    /// A new board with the caller as its one member, or with the members
    /// the caller names. `everyone` needs the manage capability.
    pub fn create(id: String, new: NewBoard, by: &Viewer) -> Result<SavedBoard, JoyError> {
        let me = by.member_id.clone().ok_or_else(no_member_id)?;
        if new.everyone && !by.manage {
            return Err(needs_manage());
        }
        let board = SavedBoard {
            id,
            title: new.title.trim().to_string(),
            group: new.group,
            groups: new.groups,
            filter: new.filter,
            list: new.list,
            created_by: Some(me.clone()),
            members: match new.members {
                Some(list) if list.is_empty() => return Err(last_member()),
                Some(list) => list,
                None => vec![me],
            },
            everyone: new.everyone,
            created: Utc::now(),
        };
        board.validate()?;
        Ok(board)
    }

    /// The rules a board keeps whatever way it was changed: a title that
    /// is not a fixed board's, and values that fit the attribute.
    pub fn validate(&self) -> Result<(), JoyError> {
        if self.title.trim().is_empty() {
            return Err(JoyError::Other("a board needs a title".into()));
        }
        if board::is_reserved(self.title.trim()) {
            return Err(JoyError::Other(format!(
                "{} is the name of a fixed board and cannot be used",
                self.title.trim()
            )));
        }
        let allowed = board::allowed_groups(self.group);
        let mut seen: Vec<&str> = Vec::new();
        for value in &self.groups {
            if let Some(allowed) = allowed {
                if !allowed.contains(&value.as_str()) {
                    return Err(unknown_group(self.group, value, &allowed.join(", ")));
                }
            }
            if seen.contains(&value.as_str()) {
                return Err(JoyError::Other(format!(
                    "{value} is listed twice in the groups"
                )));
            }
            seen.push(value);
        }
        Ok(())
    }

    /// The board of step 1 this one defines. The member IDs of the file
    /// become the keys the items carry.
    pub fn to_board(&self, project: &Project) -> Board {
        let groups = if self.group == GroupBy::Assignee {
            crate::boards::keys_of_ids(project, &self.groups)
        } else {
            self.groups.clone()
        };
        Board {
            name: self.title.clone(),
            group_by: self.group,
            groups,
            filter: self.filter.with_member_keys(project).to_spec(),
            direction: if self.list {
                Direction::Below
            } else {
                Direction::SideBySide
            },
            nesting: Nesting::Flat,
        }
    }

    /// True if `by` is one of the members of the board.
    pub fn is_member(&self, by: &Viewer) -> bool {
        by.member_id
            .as_ref()
            .is_some_and(|id| self.members.contains(id))
    }

    /// A board is read by its members and, with `everyone`, by all.
    pub fn can_read(&self, by: &Viewer) -> bool {
        self.everyone || self.is_member(by)
    }

    /// A board is written by its members.
    pub fn can_write(&self, by: &Viewer) -> bool {
        self.is_member(by)
    }

    /// Refuse unless `by` may write the board.
    pub fn ensure_writable(&self, by: &Viewer) -> Result<(), JoyError> {
        if self.can_write(by) {
            Ok(())
        } else {
            Err(JoyError::GuardDenied(
                "you are not a member of this board: only its members change it".into(),
            ))
        }
    }

    /// Set or clear `everyone`: a member who also holds manage.
    pub fn set_everyone(&mut self, value: bool, by: &Viewer) -> Result<(), JoyError> {
        self.ensure_writable(by)?;
        if !by.manage {
            return Err(needs_manage());
        }
        self.everyone = value;
        Ok(())
    }

    /// Add a member: only a member of the board does. True if the
    /// member was not listed before.
    pub fn share(&mut self, member_id: &str, by: &Viewer) -> Result<bool, JoyError> {
        self.ensure_writable(by)?;
        if self.members.iter().any(|m| m == member_id) {
            return Ok(false);
        }
        self.members.push(member_id.to_string());
        Ok(true)
    }

    /// Remove a member: only a member of the board does, and the last
    /// member stays.
    pub fn unshare(&mut self, member_id: &str, by: &Viewer) -> Result<(), JoyError> {
        self.ensure_writable(by)?;
        if !self.members.iter().any(|m| m == member_id) {
            return Err(JoyError::Other(format!(
                "{} is not a member of this board",
                crate::member_ref::resolve_str(member_id)
            )));
        }
        if self.members.len() == 1 {
            return Err(last_member());
        }
        self.members.retain(|m| m != member_id);
        Ok(())
    }

    /// Whose the board is, for a list.
    pub fn whose(&self) -> Whose {
        if self.everyone {
            Whose::Everyone
        } else if self.members.len() == 1 {
            Whose::Own
        } else {
            Whose::Shared(self.members.len())
        }
    }
}

/// Whose a board is, as `joy board ls` says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    Fixed,
    Everyone,
    Own,
    Shared(usize),
}

impl std::fmt::Display for Whose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Whose::Fixed => f.write_str("fixed"),
            Whose::Everyone => f.write_str("everyone"),
            Whose::Own => f.write_str("own"),
            Whose::Shared(n) => write!(f, "shared with {n}"),
        }
    }
}

/// The file name of a board: its ID and the slug of its title.
pub fn board_filename(id: &str, title: &str) -> String {
    format!("{}-{}.yaml", id, slugify(title))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boards::*;

    fn said<T: std::fmt::Debug>(result: Result<T, JoyError>) -> String {
        result.unwrap_err().to_string()
    }
    use tempfile::tempdir;

    fn viewer(id: &str, manage: bool) -> Viewer {
        Viewer {
            member_id: Some(id.to_string()),
            manage,
        }
    }

    fn new_board(name: &str) -> NewBoard {
        NewBoard {
            title: name.to_string(),
            group: GroupBy::Tag,
            groups: vec![],
            filter: StoredFilter::default(),
            list: false,
            everyone: false,
            members: None,
        }
    }

    fn board(id: &str, name: &str, owner: &str) -> SavedBoard {
        SavedBoard::create(id.into(), new_board(name), &viewer(owner, false)).unwrap()
    }

    #[test]
    fn a_new_board_says_when_and_by_whom_it_was_made() {
        let b = board("T-BD-01-AA", "Mine", "m-one");
        assert_eq!(b.created_by.as_deref(), Some("m-one"));
        let yaml = serde_yaml_ng::to_string(&b).unwrap();
        let back: SavedBoard = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, b);
    }

    // --- the stored filter -------------------------------------------

    #[test]
    fn a_stored_filter_keeps_only_what_is_set() {
        let spec = FilterSpec {
            tag: Some("ui".into()),
            status: vec![Status::Open],
            all: true,
            ..Default::default()
        };
        let stored = StoredFilter::from_spec(&spec);
        let yaml = serde_yaml_ng::to_string(&stored).unwrap();
        assert_eq!(yaml, "status:\n- open\ntag: ui\n");
        assert!(StoredFilter::default().is_empty());
        assert_eq!(
            serde_yaml_ng::to_string(&StoredFilter::default()).unwrap(),
            "{}\n"
        );
    }

    #[test]
    fn a_stored_filter_comes_back_as_it_went_in() {
        let spec = FilterSpec {
            parent: Some("JOY-0001".into()),
            item_type: vec![ItemType::Bug, ItemType::Task],
            status: vec![Status::InProgress],
            priority: vec![Priority::High],
            milestone: Some("JOY-MS-01-AA".into()),
            tag: Some("ui".into()),
            version: Some("1.0".into()),
            members: MemberFilter::Specific(vec!["m-abc".into()]),
            created: Some("2026-11-01..2026-11-30".parse().unwrap()),
            updated: Some("7d".parse().unwrap()),
            from: Some("2026-12-01..".parse().unwrap()),
            until: Some("..2026-12-31".parse().unwrap()),
            blocked: true,
            jobs: true,
            all: true,
        };
        let stored = StoredFilter::from_spec(&spec);
        let yaml = serde_yaml_ng::to_string(&stored).unwrap();
        let back: StoredFilter = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, stored);
        let spec_back = back.to_spec();
        assert_eq!(spec_back.parent, spec.parent);
        assert_eq!(spec_back.item_type, spec.item_type);
        assert_eq!(spec_back.status, spec.status);
        assert_eq!(spec_back.priority, spec.priority);
        assert_eq!(spec_back.milestone, spec.milestone);
        assert_eq!(spec_back.tag, spec.tag);
        assert_eq!(spec_back.version, spec.version);
        assert_eq!(spec_back.created, spec.created);
        assert_eq!(spec_back.updated, spec.updated);
        assert_eq!(spec_back.from, spec.from);
        assert_eq!(spec_back.until, spec.until);
        assert_eq!(spec_back.members, spec.members);
        assert!(spec_back.blocked && spec_back.jobs);
        // A board always lets closed and deferred items through.
        assert!(spec_back.all);
    }

    #[test]
    fn the_member_filter_has_three_stored_forms() {
        for members in [
            MemberFilter::Unassigned,
            MemberFilter::AnyAssigned,
            MemberFilter::Specific(vec!["a".into(), "b".into()]),
        ] {
            let stored = StoredFilter::from_spec(&FilterSpec {
                members: members.clone(),
                ..Default::default()
            });
            let yaml = serde_yaml_ng::to_string(&stored).unwrap();
            let back: StoredFilter = serde_yaml_ng::from_str(&yaml).unwrap();
            assert_eq!(back.to_spec().members, members, "{yaml}");
        }
    }

    #[test]
    fn pinning_replaces_what_is_set_and_leaves_the_rest() {
        let mut stored = StoredFilter {
            tag: Some("ui".into()),
            status: vec![Status::Open],
            ..Default::default()
        };
        stored.pin(&StoredFilter {
            tag: Some("api".into()),
            priority: vec![Priority::High],
            ..Default::default()
        });
        assert_eq!(stored.tag.as_deref(), Some("api"));
        assert_eq!(stored.status, vec![Status::Open]);
        assert_eq!(stored.priority, vec![Priority::High]);
    }

    // --- the board ----------------------------------------------------

    #[test]
    fn a_new_board_has_the_caller_as_its_one_member() {
        let b = board("T-BD-01-AA", "Mine", "m-one");
        assert_eq!(b.members, vec!["m-one".to_string()]);
        assert!(!b.everyone);
        assert_eq!(b.whose(), Whose::Own);
    }

    #[test]
    fn a_name_of_a_fixed_board_is_refused_whatever_its_case() {
        for name in ["kanban", "Roadmap", "JOBS", "decisions", "Ideas"] {
            let err =
                SavedBoard::create("T-BD-01-AA".into(), new_board(name), &viewer("m-1", false))
                    .unwrap_err();
            assert!(
                err.to_string()
                    .ends_with("is the name of a fixed board and cannot be used"),
                "{name}"
            );
        }
        assert_eq!(
            SavedBoard::create("T-BD-01-AA".into(), new_board("  "), &viewer("m-1", false))
                .unwrap_err()
                .to_string(),
            "a board needs a title"
        );
    }

    #[test]
    fn groups_have_to_fit_the_group() {
        let mut new = new_board("By status");
        new.group = GroupBy::Status;
        new.groups = vec!["open".into(), "done".into()];
        let err = SavedBoard::create("T-BD-01-AA".into(), new.clone(), &viewer("m-1", false))
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "done is not a status (use: new, open, in-progress, review, closed, deferred)"
        );
        new.groups = vec!["open".into(), "open".into()];
        assert_eq!(
            SavedBoard::create("T-BD-01-AA".into(), new.clone(), &viewer("m-1", false))
                .unwrap_err()
                .to_string(),
            "open is listed twice in the groups"
        );
        new.groups = vec!["review".into(), "open".into()];
        assert!(SavedBoard::create("T-BD-01-AA".into(), new, &viewer("m-1", false)).is_ok());
        // Tags are open.
        let mut tags = new_board("Tags");
        tags.groups = vec!["ui".into(), "api".into()];
        assert!(SavedBoard::create("T-BD-01-AA".into(), tags, &viewer("m-1", false)).is_ok());
    }

    #[test]
    fn a_caller_without_a_member_id_makes_no_board() {
        let nobody = Viewer::default();
        assert_eq!(
            SavedBoard::create("T-BD-01-AA".into(), new_board("X"), &nobody)
                .unwrap_err()
                .to_string(),
            no_member_id().to_string()
        );
    }

    #[test]
    fn a_file_comes_back_as_it_went_in() {
        let mut b = board("T-BD-01-AA", "By tag", "m-one");
        b.groups = vec!["ui".into(), "api".into()];
        b.filter.status = vec![Status::Open];
        b.list = true;
        b.members.push("m-two".into());
        let yaml = serde_yaml_ng::to_string(&b).unwrap();
        let back: SavedBoard = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, b);
        assert!(yaml.contains("members:"));
        assert!(!yaml.contains('@'));
    }

    // --- who reads and who writes -------------------------------------

    #[test]
    fn a_board_is_read_by_its_members_and_by_all_when_everyone_is_set() {
        let mut b = board("T-BD-01-AA", "Mine", "m-one");
        let member = viewer("m-one", false);
        let other = viewer("m-two", false);
        assert!(b.can_read(&member) && b.can_write(&member));
        assert!(!b.can_read(&other) && !b.can_write(&other));
        assert!(!b.can_read(&Viewer::default()));
        b.everyone = true;
        // Everyone reads it, only the members write it.
        assert!(b.can_read(&other));
        assert!(b.can_read(&Viewer::default()));
        assert!(!b.can_write(&other));
        assert_eq!(b.whose(), Whose::Everyone);
    }

    #[test]
    fn everyone_is_set_by_a_member_who_holds_manage() {
        let mut b = board("T-BD-01-AA", "Mine", "m-one");
        assert_eq!(
            said(b.set_everyone(true, &viewer("m-one", false))),
            "guard denied: setting or clearing everyone needs the manage capability"
        );
        // A manager who is no member does not change the board.
        assert_eq!(
            said(b.set_everyone(true, &viewer("m-two", true))),
            "guard denied: you are not a member of this board: only its members change it"
        );
        assert!(!b.everyone);
        b.set_everyone(true, &viewer("m-one", true)).unwrap();
        assert!(b.everyone);
        assert_eq!(
            said(b.set_everyone(false, &viewer("m-one", false))),
            "guard denied: setting or clearing everyone needs the manage capability"
        );
        b.set_everyone(false, &viewer("m-one", true)).unwrap();
        assert!(!b.everyone);
    }

    #[test]
    fn a_new_board_for_everyone_needs_manage() {
        let mut new = new_board("All");
        new.everyone = true;
        assert_eq!(
            SavedBoard::create("T-BD-01-AA".into(), new.clone(), &viewer("m-1", false))
                .unwrap_err()
                .to_string(),
            "guard denied: setting or clearing everyone needs the manage capability"
        );
        let b = SavedBoard::create("T-BD-01-AA".into(), new, &viewer("m-1", true)).unwrap();
        assert!(b.everyone);
    }

    #[test]
    fn only_a_member_shares_and_unshares() {
        let mut b = board("T-BD-01-AA", "Mine", "m-one");
        assert_eq!(
            said(b.share("m-two", &viewer("m-three", false))),
            "guard denied: you are not a member of this board: only its members change it"
        );
        assert!(b.share("m-two", &viewer("m-one", false)).unwrap());
        assert!(!b.share("m-two", &viewer("m-one", false)).unwrap());
        assert_eq!(b.whose(), Whose::Shared(2));
        // The new member is a member now.
        assert_eq!(
            said(b.unshare("m-one", &viewer("m-three", false))),
            "guard denied: you are not a member of this board: only its members change it"
        );
        assert_eq!(
            said(b.unshare("m-three", &viewer("m-two", false))),
            "m-three is not a member of this board"
        );
        b.unshare("m-one", &viewer("m-two", false)).unwrap();
        assert_eq!(b.members, vec!["m-two".to_string()]);
    }

    #[test]
    fn the_last_member_cannot_be_removed() {
        let mut b = board("T-BD-01-AA", "Mine", "m-one");
        assert_eq!(
            said(b.unshare("m-one", &viewer("m-one", false))),
            "the last member cannot be removed: remove the board instead"
        );
        assert_eq!(b.members.len(), 1);
    }

    // --- lists and lookups --------------------------------------------

    #[test]
    fn the_list_has_the_fixed_boards_first_and_the_boards_the_caller_sees() {
        let mine = board("T-BD-01-AA", "Mine", "m-one");
        let theirs = board("T-BD-02-BB", "Theirs", "m-two");
        let mut open = board("T-BD-03-CC", "Open", "m-two");
        open.everyone = true;
        let all = vec![mine, theirs, open];
        let entries = list_entries(&all, &viewer("m-one", false));
        let names: Vec<&str> = entries.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(
            names,
            [
                "decisions",
                "ideas",
                "jobs",
                "kanban",
                "roadmap",
                "Mine",
                "Open"
            ]
        );
        assert!(entries[..5].iter().all(|e| e.id.is_none()));
        assert_eq!(entries[5].id.as_deref(), Some("T-BD-01-AA"));
        assert_eq!(entries[5].whose, Whose::Own);
        assert_eq!(entries[6].whose, Whose::Everyone);
    }

    #[test]
    fn a_board_the_caller_may_not_read_is_not_found() {
        let theirs = board("T-BD-02-BB", "Theirs", "m-two");
        let all = vec![theirs];
        let me = viewer("m-one", false);
        assert!(matches!(find(&all, &me, "T-BD-02-BB"), Found::Unknown));
        assert!(matches!(find(&all, &me, "theirs"), Found::Unknown));
        assert!(matches!(
            find(&all, &viewer("m-two", false), "T-BD-02-BB"),
            Found::Saved(_)
        ));
    }

    #[test]
    fn a_fixed_name_finds_the_fixed_board_and_an_id_the_saved_one() {
        let mine = board("T-BD-01-AA", "Mine", "m-one");
        let all = vec![mine];
        let me = viewer("m-one", false);
        assert!(matches!(find(&all, &me, "Kanban"), Found::Fixed(_)));
        assert!(matches!(find(&all, &me, "t-bd-01-aa"), Found::Saved(_)));
        // The short form of the ID, without the hash characters.
        assert!(matches!(find(&all, &me, "T-BD-01"), Found::Saved(_)));
        assert!(matches!(find(&all, &me, "mine"), Found::Saved(_)));
        assert!(matches!(find_by_id(&all, &me, "mine"), Found::Unknown));
        assert!(matches!(find_by_id(&all, &me, "kanban"), Found::Unknown));
    }

    #[test]
    fn the_same_name_may_stand_for_several_boards() {
        let a = board("T-BD-01-AA", "Sprint", "m-one");
        let b = board("T-BD-02-AA", "Sprint", "m-one");
        let all = vec![a, b];
        match find(&all, &viewer("m-one", false), "sprint") {
            Found::Several(list) => {
                let ids: Vec<&str> = list.iter().map(|b| b.id.as_str()).collect();
                assert_eq!(ids, ["T-BD-01-AA", "T-BD-02-AA"]);
            }
            other => panic!("expected several, got {other:?}"),
        }
        // Another member's board of that name does not count.
        let c = board("T-BD-03-AA", "Sprint", "m-two");
        let all = vec![all[0].clone(), c];
        assert!(matches!(
            find(&all, &viewer("m-one", false), "sprint"),
            Found::Saved(_)
        ));
    }

    // --- the files ----------------------------------------------------

    #[test]
    fn the_file_is_named_by_id_and_slug_under_config_boards() {
        let dir = tempdir().unwrap();
        let b = board("T-BD-01-AA", "My Sprint Board", "m-one");
        save_board(dir.path(), &b).unwrap();
        let file = dir
            .path()
            .join(".joy/config/boards/T-BD-01-AA-my-sprint-board.yaml");
        assert!(file.is_file(), "{file:?}");
        assert_eq!(load_boards(dir.path()).unwrap(), vec![b]);
    }

    #[test]
    fn nothing_is_read_where_there_is_no_directory() {
        let dir = tempdir().unwrap();
        assert!(load_boards(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn a_board_file_from_before_says_name_and_is_read_with_its_title() {
        let dir = tempdir().unwrap();
        let boards = dir.path().join(".joy/config/boards");
        std::fs::create_dir_all(&boards).unwrap();
        std::fs::write(
            boards.join("T-BD-01-AA-mine.yaml"),
            "id: T-BD-01-AA\nname: Mine\ngroup: tag\nlist: false\nmembers: [m-one]\ncreated: 2026-11-30T10:00:00Z\ncreated_by: m-one\n",
        )
        .unwrap();
        let loaded = load_boards(dir.path()).unwrap();
        assert_eq!(loaded[0].title, "Mine");
        update_board(dir.path(), &loaded[0]).unwrap();
        let text = std::fs::read_to_string(boards.join("T-BD-01-AA-mine.yaml")).unwrap();
        assert!(
            text.contains("title: Mine") && !text.contains("name:"),
            "{text}"
        );
    }

    #[test]
    fn a_rename_moves_the_file_and_a_delete_removes_it() {
        let dir = tempdir().unwrap();
        let mut b = board("T-BD-01-AA", "Old", "m-one");
        save_board(dir.path(), &b).unwrap();
        b.title = "New".into();
        update_board(dir.path(), &b).unwrap();
        let boards_dir = dir.path().join(".joy/config/boards");
        assert!(!boards_dir.join("T-BD-01-AA-old.yaml").exists());
        assert!(boards_dir.join("T-BD-01-AA-new.yaml").is_file());
        assert_eq!(load_boards(dir.path()).unwrap().len(), 1);
        delete_board(dir.path(), "T-BD-01-AA").unwrap();
        assert!(load_boards(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn ids_count_up_and_the_same_name_gets_its_own_board() {
        let dir = tempdir().unwrap();
        let first = next_id(dir.path(), "TST", "Sprint").unwrap();
        assert!(first.starts_with("TST-BD-01-"), "{first}");
        assert_eq!(first.len(), "TST-BD-01-AA".len());
        let mut b = board(&first, "Sprint", "m-one");
        b.id = first.clone();
        save_board(dir.path(), &b).unwrap();
        let second = next_id(dir.path(), "TST", "Sprint").unwrap();
        assert!(second.starts_with("TST-BD-02-"), "{second}");
        // The name's hash is the same, the counter tells them apart.
        assert_eq!(first[first.len() - 2..], second[second.len() - 2..]);
        let mut twin = board(&second, "Sprint", "m-one");
        twin.id = second.clone();
        save_board(dir.path(), &twin).unwrap();
        assert_eq!(load_boards(dir.path()).unwrap().len(), 2);
    }

    // --- the groups a board starts with -------------------------------

    fn tagged(id: &str, tags: &[&str], assignees: &[&str]) -> crate::model::item::Item {
        use crate::model::item::{Assignee, Item};
        let mut i = Item::new(
            id.into(),
            id.into(),
            ItemType::Task,
            Priority::Medium,
            vec![],
        );
        i.tags = tags.iter().map(|t| t.to_string()).collect();
        i.assignees = assignees
            .iter()
            .map(|a| Assignee {
                member: (*a).to_string().into(),
                capabilities: vec![],
            })
            .collect();
        i
    }

    #[test]
    fn a_new_board_over_a_fixed_list_or_milestones_starts_with_all() {
        let items = vec![tagged("A", &["ui"], &[])];
        for g in [
            GroupBy::Status,
            GroupBy::Type,
            GroupBy::Priority,
            GroupBy::Validity,
            GroupBy::Milestone,
        ] {
            assert!(starting_groups(g, "me", &items, &|k| k.into()).is_empty());
        }
    }

    #[test]
    fn a_new_tag_board_starts_with_the_first_five_tags_alphabetically() {
        let items = vec![
            tagged("A", &["zeta", "beta", "ui"], &[]),
            tagged("B", &["alpha", "gamma", "delta", "beta"], &[]),
        ];
        let start = starting_groups(GroupBy::Tag, "me", &items, &|k| k.into());
        assert_eq!(start.len(), START_GROUPS);
        assert_eq!(start, ["alpha", "beta", "delta", "gamma", "ui"]);
        // Fewer tags than the limit: all of them.
        let few = vec![tagged("A", &["x"], &[])];
        assert_eq!(
            starting_groups(GroupBy::Tag, "me", &few, &|k| k.into()),
            ["x"]
        );
        assert!(starting_groups(GroupBy::Tag, "me", &[], &|k| k.into()).is_empty());
    }

    #[test]
    fn a_new_assignee_board_starts_with_the_caller_then_the_others_by_name() {
        let items = vec![
            tagged("A", &[], &["k-zed", "me"]),
            tagged("B", &[], &["k-amy", "k-bob"]),
            tagged("C", &[], &["k-cat", "k-dan", "k-eve"]),
        ];
        // The key sorts differently from the name: names decide.
        let name = |k: &str| match k {
            "k-zed" => "Aaron".to_string(),
            other => other.to_string(),
        };
        let start = starting_groups(GroupBy::Assignee, "me", &items, &name);
        assert_eq!(start, ["me", "k-zed", "k-amy", "k-bob", "k-cat"]);
        assert_eq!(start.len(), START_GROUPS);
        // The caller stands first even with nothing assigned to them.
        let start = starting_groups(GroupBy::Assignee, "me", &[], &name);
        assert_eq!(start, ["me"]);
    }

    #[test]
    fn a_milestone_group_has_to_be_a_milestone_of_the_project() {
        let known = vec!["T-MS-01-AA".to_string()];
        let mut b = board("T-BD-01-AA", "M", "m-one");
        b.group = GroupBy::Milestone;
        b.groups = vec!["T-MS-01-AA".into()];
        assert!(check_milestones(&b, &known).is_ok());
        b.groups.push("T-MS-09-ZZ".into());
        assert_eq!(
            said(check_milestones(&b, &known)),
            "T-MS-09-ZZ is not a milestone (use: T-MS-01-AA)"
        );
        // Tags and assignees nobody has yet are fine.
        let mut tags = board("T-BD-02-AA", "T", "m-one");
        tags.groups = vec!["brand-new".into()];
        assert!(check_milestones(&tags, &known).is_ok());
    }

    // --- the viewer ---------------------------------------------------

    #[test]
    fn a_viewer_comes_from_the_project_member() {
        use crate::model::project::{Member, MemberCapabilities};
        let mut project = Project::new("Test".into(), Some("TST".into()));
        let mut lead = Member::person(MemberCapabilities::All);
        lead.file_id = Some("m-lead".into());
        let mut dev = Member::person(MemberCapabilities::Specific(Default::default()));
        dev.file_id = Some("m-dev".into());
        project.register_member("lead@x.org", lead).unwrap();
        project.register_member("dev@x.org", dev).unwrap();
        let lead = Viewer::of(&project, "lead@x.org");
        assert_eq!(lead.member_id.as_deref(), Some("m-lead"));
        assert!(lead.manage);
        let dev = Viewer::of(&project, "dev@x.org");
        assert_eq!(dev.member_id.as_deref(), Some("m-dev"));
        assert!(!dev.manage);
        assert_eq!(Viewer::of(&project, "who@x.org"), Viewer::default());
        // The IDs of members come back from names, addresses and IDs.
        assert_eq!(member_id_of(&project, "dev@x.org").unwrap(), "m-dev");
        assert_eq!(member_id_of(&project, "m-dev").unwrap(), "m-dev");
        assert!(member_id_of(&project, "who@x.org").is_err());
        assert_eq!(
            member_key_of(&project, "m-lead").as_deref(),
            Some("lead@x.org")
        );
    }

    // --- member IDs in the file --------------------------------------

    fn team() -> Project {
        use crate::model::project::{Member, MemberCapabilities};
        let mut project = Project::new("Test".into(), Some("TST".into()));
        for (key, id) in [("lead@x.org", "m-lead"), ("dev@x.org", "m-dev")] {
            let mut m = Member::person(MemberCapabilities::All);
            m.file_id = Some(id.into());
            project.register_member(key, m).unwrap();
        }
        project
    }

    #[test]
    fn a_pinned_member_filter_is_stored_as_ids_and_drawn_as_keys() {
        let project = team();
        let spec = FilterSpec {
            members: MemberFilter::Specific(vec!["dev@x.org".into()]),
            ..Default::default()
        };
        let stored = StoredFilter::from_spec(&spec)
            .with_member_ids(&project)
            .unwrap();
        assert_eq!(
            stored.assignee,
            Some(StoredMembers::Named(vec!["m-dev".into()]))
        );
        assert!(!serde_yaml_ng::to_string(&stored).unwrap().contains('@'));
        assert_eq!(
            stored.with_member_keys(&project).to_spec().members,
            MemberFilter::Specific(vec!["dev@x.org".into()])
        );
        // A name the project does not know is refused, not stored.
        let stranger = StoredFilter::from_spec(&FilterSpec {
            members: MemberFilter::Specific(vec!["who@x.org".into()]),
            ..Default::default()
        });
        assert!(stranger.with_member_ids(&project).is_err());
    }

    #[test]
    fn an_assignee_board_keeps_ids_and_draws_with_keys() {
        let project = team();
        let mut b = board("T-BD-01-AA", "People", "m-lead");
        b.group = GroupBy::Assignee;
        b.groups = ids_of(&project, &["dev@x.org".into(), "m-lead".into()]).unwrap();
        assert_eq!(b.groups, ["m-dev", "m-lead"]);
        assert!(!serde_yaml_ng::to_string(&b).unwrap().contains('@'));
        assert_eq!(b.to_board(&project).groups, ["dev@x.org", "lead@x.org"]);
        // A member who left stays as the ID and matches nothing.
        b.groups.push("m-gone".into());
        assert_eq!(b.to_board(&project).groups[2], "m-gone");
    }

    #[test]
    fn list_chooses_the_direction_and_a_saved_board_stores_no_tree() {
        let project = team();
        let mut b = board("T-BD-01-AA", "Layout", "m-lead");
        let drawn = b.to_board(&project);
        assert_eq!(drawn.direction, Direction::SideBySide);
        assert_eq!(drawn.nesting, Nesting::Flat);
        b.list = true;
        let drawn = b.to_board(&project);
        assert_eq!(drawn.direction, Direction::Below);
        // what is nested is the call's to say, never the file's
        assert_eq!(drawn.nesting, Nesting::Flat);
        let yaml = serde_yaml_ng::to_string(&b).unwrap();
        assert!(
            yaml.contains("list: true") && !yaml.contains("tree"),
            "{yaml}"
        );
    }

    // --- unpinning ----------------------------------------------------

    #[test]
    fn unpinning_takes_back_exactly_what_is_named() {
        let mut stored = StoredFilter {
            tag: Some("ui".into()),
            status: vec![Status::Open, Status::Review],
            blocked: true,
            ..Default::default()
        };
        stored
            .unpin(&StoredFilter {
                status: vec![Status::Open],
                blocked: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(stored.status, vec![Status::Review]);
        assert!(!stored.blocked);
        assert_eq!(stored.tag.as_deref(), Some("ui"));
        stored
            .unpin(&StoredFilter {
                tag: Some("ui".into()),
                status: vec![Status::Review],
                ..Default::default()
            })
            .unwrap();
        assert!(stored.is_empty());
    }

    #[test]
    fn unpinning_what_is_not_pinned_changes_nothing() {
        let mut stored = StoredFilter {
            tag: Some("ui".into()),
            status: vec![Status::Open],
            ..Default::default()
        };
        let before = stored.clone();
        let err = stored
            .unpin(&StoredFilter {
                status: vec![Status::Open],
                tag: Some("api".into()),
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(err, "api is not pinned");
        assert_eq!(stored, before);
        assert!(stored
            .unpin(&StoredFilter {
                blocked: true,
                ..Default::default()
            })
            .is_err());
    }

    #[test]
    fn unpinning_members_by_id_and_by_keyword() {
        let mut stored = StoredFilter {
            assignee: Some(StoredMembers::Named(vec!["m-a".into(), "m-b".into()])),
            ..Default::default()
        };
        stored
            .unpin(&StoredFilter {
                assignee: Some(StoredMembers::Named(vec!["m-a".into()])),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            stored.assignee,
            Some(StoredMembers::Named(vec!["m-b".into()]))
        );
        stored
            .unpin(&StoredFilter {
                assignee: Some(StoredMembers::Named(vec!["m-b".into()])),
                ..Default::default()
            })
            .unwrap();
        assert!(stored.assignee.is_none());
        let mut none = StoredFilter {
            assignee: Some(StoredMembers::Keyword(MembersKeyword::Unassigned)),
            ..Default::default()
        };
        none.unpin(&StoredFilter {
            assignee: Some(StoredMembers::Keyword(MembersKeyword::Unassigned)),
            ..Default::default()
        })
        .unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn what_is_pinned_is_said_as_filter_options() {
        let stored = StoredFilter {
            tag: Some("ui".into()),
            status: vec![Status::Open, Status::Review],
            assignee: Some(StoredMembers::Named(vec!["m-a".into()])),
            blocked: true,
            ..Default::default()
        };
        assert_eq!(
            stored.describe(&|id| format!("<{id}>")),
            "--status open,review --tag ui --members <m-a> --blocked"
        );
        assert_eq!(StoredFilter::default().describe(&|id| id.into()), "");
    }

    #[test]
    fn a_pinned_span_is_stored_and_taken_back_like_any_value() {
        let spec = FilterSpec {
            created: Some("2026-11-01..".parse().unwrap()),
            updated: Some("14d".parse().unwrap()),
            ..Default::default()
        };
        let stored = StoredFilter::from_spec(&spec);
        let yaml = serde_yaml_ng::to_string(&stored).unwrap();
        assert_eq!(yaml, "created: 2026-11-01..\nupdated: 14d\n");
        let back: StoredFilter = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, stored);
        assert_eq!(back.to_spec().updated, spec.updated);
        assert_eq!(
            stored.describe(&|id| id.into()),
            "--created 2026-11-01.. --updated 14d"
        );
        // Pinning replaces the span, unpinning removes exactly it.
        let mut pinned = stored.clone();
        pinned.pin(&StoredFilter {
            updated: Some("7d".parse().unwrap()),
            ..Default::default()
        });
        assert_eq!(pinned.updated, Some("7d".parse().unwrap()));
        assert_eq!(
            pinned.unpin(&StoredFilter {
                updated: Some("14d".parse().unwrap()),
                ..Default::default()
            }),
            Err("14d is not pinned".to_string())
        );
        pinned
            .unpin(&StoredFilter {
                updated: Some("7d".parse().unwrap()),
                created: Some("2026-11-01..".parse().unwrap()),
                ..Default::default()
            })
            .unwrap();
        assert!(pinned.is_empty());
    }

    #[test]
    fn a_pinned_from_and_until_are_stored_and_taken_back_like_the_rest() {
        let spec = FilterSpec {
            from: Some("2026-12-01..".parse().unwrap()),
            until: Some("..2026-12-31".parse().unwrap()),
            ..Default::default()
        };
        let stored = StoredFilter::from_spec(&spec);
        let yaml = serde_yaml_ng::to_string(&stored).unwrap();
        assert_eq!(yaml, "from: 2026-12-01..\nuntil: ..2026-12-31\n");
        assert_eq!(
            stored.describe(&|id| id.into()),
            "--from 2026-12-01.. --until ..2026-12-31"
        );
        let mut pinned = stored.clone();
        assert_eq!(
            pinned.unpin(&StoredFilter {
                from: Some("2026-11-01..".parse().unwrap()),
                ..Default::default()
            }),
            Err("2026-11-01.. is not pinned".to_string())
        );
        pinned.unpin(&stored).unwrap();
        assert!(pinned.is_empty());
    }
}
