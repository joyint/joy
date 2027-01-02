// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What the plugin needs from joy, in the shape of joy's plugin interfaces.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Why a call got no result. The text is one sentence for a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Error {
    Denied(String),
    NeedsSignIn(String),
    Unreachable(String),
    NotFound(String),
    Conflict(String),
    Unavailable(String),
    Invalid(String),
    Failed(String),
}

impl Error {
    pub fn text(&self) -> &str {
        match self {
            Error::Denied(text)
            | Error::NeedsSignIn(text)
            | Error::Unreachable(text)
            | Error::NotFound(text)
            | Error::Conflict(text)
            | Error::Unavailable(text)
            | Error::Invalid(text)
            | Error::Failed(text) => text,
        }
    }
}

/// The fields of an item that Planner has a place for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub description: Option<String>,
    pub status: String,
    pub priority: String,
    pub milestone: Option<String>,
    pub assignees: Vec<String>,
    pub deps: Vec<String>,
}

/// An absent field stays as it is, an inner `None` clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Patch {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub description: Option<Option<String>>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub milestone: Option<Option<String>>,
    pub assignees: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The item after the merge.
    pub item: Item,
    pub changed: bool,
    /// The names of the fields the project refused.
    pub denied: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Milestone {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    pub email: Option<String>,
}

/// The open project.
pub trait Project {
    /// Changes whenever the project changes.
    fn state_id(&self) -> String;
    /// Without the encrypted ones.
    fn items(&self) -> Result<Vec<Item>, Error>;
    /// The ids of the encrypted items.
    fn encrypted_items(&self) -> Result<Vec<String>, Error>;
    fn milestones(&self) -> Result<Vec<Milestone>, Error>;
    fn members(&self) -> Result<Vec<Member>, Error>;
    fn create_item(&self, patch: &Patch, changed_by: Option<&str>) -> Result<Item, Error>;
    /// A three-way merge: `base` holds what both sides last agreed on. The
    /// change counts as made now.
    fn update_item(
        &self,
        id: &str,
        patch: &Patch,
        base: &Patch,
        changed_by: Option<&str>,
    ) -> Result<Written, Error>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

pub trait Network {
    /// An answer of any status is an answer.
    fn send(&self, request: &Request) -> Result<Response, Error>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Everybody in the project, through Git.
    Shared,
    /// This project on this machine.
    Local,
}

pub trait Storage {
    fn data_keys(&self, scope: Scope) -> Result<Vec<String>, Error>;
    fn data(&self, scope: Scope, key: &str) -> Result<Option<String>, Error>;
    /// `None` removes the key.
    fn set_data(&self, scope: Scope, key: &str, value: Option<&str>) -> Result<(), Error>;
    /// Across the processes of this machine, within the open project.
    fn lock(&self, key: &str, wait: Duration) -> bool;
    fn unlock(&self, key: &str);
}

/// The credentials of the person the call is made for, in this project.
pub trait Secrets {
    fn secret(&self, address: &str, key: &str) -> Result<Option<String>, Error>;
    /// `None` removes the secret.
    fn set_secret(&self, address: &str, key: &str, value: Option<&str>) -> Result<(), Error>;
}

pub trait Settings {
    fn setting(&self, key: &str) -> Option<String>;
}

/// One line of an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Text(String),
    Value {
        label: &'static str,
        value: String,
    },
    /// Several lines to hand on.
    Copy {
        label: &'static str,
        text: String,
    },
}

pub trait Screen {
    /// Whether a person is there to sign in.
    fn attended(&self) -> bool;
    fn show(&self, lines: &[Line]);
    fn cancelled(&self) -> bool;
}

/// Where a sign-in page sends the browser back to, and what it hands back
/// unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    pub address: String,
    pub state: String,
}

pub trait Browser {
    /// `None` where no browser can come back.
    fn redirect(&self) -> Option<Redirect>;
    /// Answers whether a browser was opened.
    fn open(&self, url: &str) -> bool;
    /// The query the browser came back with, `None` when it did not in time.
    fn came_back(&self, state: &str, wait: Duration) -> Option<String>;
    /// 32 bytes that nobody can guess.
    fn unguessable(&self) -> Vec<u8>;
}

pub trait Time {
    /// Milliseconds since 1970.
    fn now(&self) -> u64;
    fn sleep(&self, how_long: Duration);
    fn random(&self) -> u64;
}

pub trait Host: Project + Network + Storage + Secrets + Settings + Screen + Browser + Time {}

impl<T: Project + Network + Storage + Secrets + Settings + Screen + Browser + Time> Host for T {}
