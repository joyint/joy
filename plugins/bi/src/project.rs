// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What the reports read, in the shape of joy's `project` interface.

/// `changes` are all status changes, oldest first. Times are RFC 3339.
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(serde::Deserialize), serde(default))]
pub struct Project {
    pub items: Vec<Item>,
    pub milestones: Vec<Milestone>,
    pub changes: Vec<StatusChange>,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(serde::Deserialize), serde(default))]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub priority: String,
    pub milestone: Option<String>,
    pub assignees: Vec<String>,
    pub tags: Vec<String>,
    pub effort: Option<u8>,
    pub created: String,
}

/// `date` is a day, `YYYY-MM-DD`.
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(serde::Deserialize), serde(default))]
pub struct Milestone {
    pub id: String,
    pub title: String,
    pub date: Option<String>,
}

#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(serde::Deserialize), serde(default))]
pub struct StatusChange {
    pub item: String,
    pub at: String,
    pub to: String,
}

#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(serde::Deserialize), serde(default))]
pub struct Member {
    pub id: String,
    pub name: Option<String>,
    pub email: Option<String>,
}
