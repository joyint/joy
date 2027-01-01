// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The file that keeps the sessions of a lane. It holds a session only between
//! two turns: a turn takes its session out and puts it back once it ended
//! properly, so a session whose turn broke off is never found again and the
//! chat starts over with its whole text.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

/// What [`super::LaneConfig::store`] holds: the sessions of a lane by chat id.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LaneStore {
    pub version: u32,
    pub chats: BTreeMap<String, StoredSession>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoredSession {
    /// The tool's own session id.
    pub session: String,
    /// The message ids the session has seen.
    pub known: BTreeSet<String>,
    /// The model set on the session. None: the tool's own.
    pub model: Option<String>,
    /// The cents billed for the session so far. None: unknown.
    #[serde(default)]
    pub cents: Option<u64>,
}

/// The store at `path`; a missing or broken file, or one of a newer version, is
/// an empty store.
pub fn read_store(path: &Path) -> LaneStore {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(|store: &LaneStore| store.version <= VERSION)
        .unwrap_or_default()
}

/// Lanes that share a file change it one after the other.
static CHANGING: Mutex<()> = Mutex::new(());

pub(super) fn take(path: &Path, chat_id: &str) -> Option<StoredSession> {
    let _changing = super::lock(&CHANGING);
    let mut store = read_store(path);
    let taken = store.chats.remove(chat_id)?;
    write(path, store);
    Some(taken)
}

pub(super) fn put(path: &Path, chat_id: &str, session: StoredSession) {
    let _changing = super::lock(&CHANGING);
    let mut store = read_store(path);
    store.chats.insert(chat_id.to_string(), session);
    write(path, store);
}

/// A file that cannot be replaced is removed: what it says is out of date.
fn write(path: &Path, mut store: LaneStore) {
    store.version = VERSION;
    let written = serde_json::to_vec(&store)
        .map_err(std::io::Error::from)
        .and_then(|bytes| joy_core::util::private_file::write_private(path, &bytes));
    if let Err(e) = written {
        tracing::warn!(error = %e, "the sessions of the lane could not be saved");
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str) -> StoredSession {
        StoredSession {
            session: id.into(),
            known: BTreeSet::from(["m1".to_string()]),
            model: None,
            cents: Some(5),
        }
    }

    #[test]
    fn a_session_is_in_the_file_only_between_turns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        put(&path, "a", session("s-a"));
        put(&path, "b", session("s-b"));
        assert_eq!(take(&path, "a"), Some(session("s-a")));
        assert_eq!(take(&path, "a"), None);
        let store = read_store(&path);
        assert_eq!(store.version, VERSION);
        assert_eq!(store.chats.keys().collect::<Vec<_>>(), ["b"]);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_nobody_can_use_is_an_empty_store_and_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        assert_eq!(read_store(&path), LaneStore::default());
        put(&path, "a", session("s-a"));
        let whole = std::fs::read_to_string(&path).unwrap();
        let newer = whole.replace("\"version\":1", "\"version\":2");
        assert_ne!(newer, whole);
        for content in ["", "not json", &whole[..whole.len() / 2], &newer] {
            std::fs::write(&path, content).unwrap();
            assert_eq!(read_store(&path), LaneStore::default(), "{content}");
            assert_eq!(take(&path, "a"), None);
            put(&path, "b", session("s-b"));
            assert_eq!(read_store(&path).chats.keys().collect::<Vec<_>>(), ["b"]);
        }
    }

    #[test]
    fn a_session_saved_without_its_cost_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        let saved = r#"{"version":1,"chats":{"a":{"session":"s","known":["m1"],"model":null}}}"#;
        std::fs::write(&path, saved).unwrap();
        let expected = StoredSession {
            cents: None,
            ..session("s")
        };
        assert_eq!(take(&path, "a"), Some(expected));
    }

    #[test]
    fn a_file_that_cannot_be_written_stops_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("sessions.json");
        put(&path, "a", session("s-a"));
        assert_eq!(read_store(&path), LaneStore::default());
    }
}
