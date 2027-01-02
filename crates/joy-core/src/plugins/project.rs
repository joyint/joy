// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a plugin sees of a project and may change in it.

use super::Error;

/// One project, for one plugin acting for one person. Whoever creates the value
/// binds all three, so no call names them again.
///
/// The plugin host has already checked that the person allowed the plugin to
/// read, create or change items before it calls. The implementation checks
/// everything the project itself decides (membership, capabilities, gates, the
/// scope of a job session), merges, writes and logs. What an encrypted item says
/// it hands out to nobody, whoever holds the key.
///
/// Calls come from any thread and may block. They are not cancelled: a call
/// whose plugin ran out of time still finishes.
pub trait ProjectAccess: Send + Sync {
    /// A value that differs whenever something in the project changed. Asked
    /// about once a second, so it costs no reading of items.
    fn state_id(&self) -> String;

    /// Without the encrypted ones.
    fn items(&self) -> Result<Vec<Item>, Error>;

    /// The ids of the encrypted items, so that an item encrypted later differs
    /// from a deleted one.
    fn encrypted_items(&self) -> Result<Vec<String>, Error>;

    /// `patch.title` and `patch.kind` are required, the rest takes the
    /// project's defaults. `changed_by` names who made the item in the other
    /// tool.
    fn create_item(&self, patch: Patch, changed_by: Option<&str>) -> Result<Item, Error>;

    /// Three-way merge: `base` holds the values both sides last agreed on,
    /// `changed_at` is when the other side changed (RFC 3339). Without `base`
    /// the patch applies as it stands. A field the project refuses is named in
    /// [`Written::denied`] and does not hold back the others.
    fn update_item(
        &self,
        id: &str,
        patch: Patch,
        base: Option<Patch>,
        changed_at: Option<&str>,
        changed_by: Option<&str>,
    ) -> Result<Written, Error>;

    fn comments(&self, id: &str) -> Result<Vec<Comment>, Error>;

    fn add_comment(&self, id: &str, text: &str, changed_by: Option<&str>)
        -> Result<Comment, Error>;

    /// The status changes in joy's log since `since` (RFC 3339), oldest first.
    fn status_changes(&self, since: &str) -> Result<Vec<StatusChange>, Error>;

    fn milestones(&self) -> Result<Vec<Milestone>, Error>;

    /// Answers the new milestone's id.
    fn create_milestone(&self, title: &str) -> Result<String, Error>;

    fn members(&self) -> Result<Vec<Member>, Error>;
}

/// Times are RFC 3339; `start` and `until` are as the item holds them, a day or
/// a moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub description: Option<String>,
    pub status: String,
    pub priority: String,
    pub parent: Option<String>,
    pub milestone: Option<String>,
    pub assignees: Vec<String>,
    pub deps: Vec<String>,
    pub tags: Vec<String>,
    pub effort: Option<u8>,
    pub version: Option<String>,
    pub start: Option<String>,
    pub until: Option<String>,
    pub validity: Option<String>,
    pub created: String,
    pub updated: String,
}

/// An absent field stays as it is, an inner `None` clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Patch {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub description: Option<Option<String>>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub parent: Option<Option<String>>,
    pub milestone: Option<Option<String>>,
    pub assignees: Option<Vec<String>>,
    pub deps: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub effort: Option<Option<u8>>,
    pub version: Option<Option<String>>,
    pub start: Option<Option<String>>,
    pub until: Option<Option<String>>,
    pub validity: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The item after the merge.
    pub item: Item,
    pub changed: bool,
    /// The names of the fields of [`Patch`] that were refused.
    pub denied: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comment {
    /// Stable: built from the author and the time of creation.
    pub id: String,
    pub author: Option<String>,
    pub created: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Milestone {
    pub id: String,
    pub title: String,
    pub date: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusChange {
    pub item: String,
    pub at: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    pub name: Option<String>,
    pub email: Option<String>,
}
