// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Chat-store migrations, the third kind next to joy-core's
//! `migrations::project_yaml` (on read) and `migrations::repo` (at sync time).
//! No key is needed: sealing wraps for the members' public keys, so the CLI at
//! version sync and the platform at project load can convert a chat without
//! opening it.
//!
//! Each migration is a date-prefixed `m_<yyyy_mm>_<slug>.rs` module, removable
//! by deleting the file and its lines in [`pending`] and [`apply`].

mod m_2026_07_sealed_chat_layout;

use std::path::Path;

use joy_core::error::JoyError;

/// One chat waiting for a migration, named so a command can report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub chat_id: String,
    /// What would happen to it, in one short line.
    pub what: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub chat_id: String,
    pub what: &'static str,
}

/// One chat a migration dropped from the chat ref, and why: nobody can read it,
/// so it neither converts nor belongs on the ref every clone merges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    pub chat_id: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Outcome {
    pub done: Vec<Applied>,
    pub skipped: Vec<Skipped>,
    pub dropped: Vec<Dropped>,
}

/// One chat a migration deliberately did NOT touch, and why. A chat that
/// cannot be converted must stay as it is and be named, never be
/// half-converted or silently emptied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub chat_id: String,
    pub why: String,
}

/// What is waiting, without touching a key. Safe to call anywhere,
/// including from a command that has no passphrase.
pub fn pending(root: &Path) -> Result<Vec<Pending>, JoyError> {
    m_2026_07_sealed_chat_layout::pending(root)
}

/// Run every chat migration; report what was converted, dropped and left alone.
/// No key: sealing wraps for the members' public keys.
///
/// A standing migration: it stays registered for projects that migrate on a
/// late `joy update`, and idempotent (a converted chat is not listed; an
/// already dropped chat is a quiet success of
/// [`crate::chat_ref::remove_chat`]). Unconverted chats of other clones reach
/// everyone through the forge; [`crate::chat_ref::merge_refs`] settles that.
pub fn apply(root: &Path) -> Result<Outcome, JoyError> {
    m_2026_07_sealed_chat_layout::apply(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use joy_chat::model::chat::{Chat, ChatMessage, MessageKind};
    use joy_core::auth::IdentityKeypair;
    use joy_core::member_ref::MemberRef;

    /// A project with one member who holds a key, and their seed.
    fn project() -> (tempfile::TempDir, [u8; 32]) {
        let dir = tempfile::tempdir().unwrap();
        joy_core::init::init(joy_core::init::InitOptions {
            name: Some("Migrating".into()),
            acronym: Some("MG".into()),
            user: Some("horst@example.com".into()),
            ..joy_core::init::InitOptions::new(dir.path().to_path_buf())
        })
        .unwrap();
        let seed = [7u8; 32];
        let mut project = joy_core::store::load_project(dir.path()).unwrap();
        project
            .member_by_key_mut("horst@example.com")
            .unwrap()
            .verify_key = Some(IdentityKeypair::from_seed(&seed).public_key().to_hex());
        joy_core::store::write_yaml(
            &joy_core::store::joy_dir(dir.path()).join(joy_core::store::PROJECT_FILE),
            &project,
        )
        .unwrap();
        (dir, seed)
    }

    /// A chat in the shape an older joy wrote: meta.yaml + messages/.
    fn legacy_chat(root: &std::path::Path, id: &str, text: &str) {
        let at = "2026-07-19T00:00:01Z".parse().unwrap();
        let mut chat = Chat::new(id, vec![MemberRef::new("horst@example.com")], at);
        chat.title = Some("Old room".into());
        chat.messages.push(ChatMessage {
            id: "m1".into(),
            at,
            author: MemberRef::new("horst@example.com"),
            text: text.into(),
            kind: MessageKind::Text,
            delegated_by: None,
            turn_ms: None,
            tool_steps: None,
            tool: None,
            payload: None,
            details: None,
            attempt: 0,
            reason: None,
            parts: Vec::new(),
        });
        crate::chat_ref::save_legacy_chat_for_tests(root, &chat);
    }

    #[test]
    fn a_repository_without_chats_has_nothing_to_migrate() {
        let (dir, _seed) = project();
        assert_eq!(pending(dir.path()).unwrap(), Vec::new());
        assert_eq!(apply(dir.path()).unwrap(), Outcome::default());
    }

    #[test]
    fn a_legacy_chat_is_named_without_a_key_and_sealed_with_one() {
        let (dir, seed) = project();
        let root = dir.path();
        legacy_chat(root, "aaaa0000aaaa0000aaaa0000aaaa0000", "was frueher war");

        let waiting = pending(root).unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].chat_id, "aaaa0000aaaa0000aaaa0000aaaa0000");
        assert!(crate::chat_store::snapshot(root, &waiting[0].chat_id)
            .unwrap()
            .is_none());

        let out = apply(root).unwrap();
        assert_eq!(out.done.len(), 1);
        assert!(out.skipped.is_empty() && out.dropped.is_empty(), "{out:?}");

        assert!(crate::chat_store::snapshot(root, &waiting[0].chat_id)
            .unwrap()
            .is_some());
        let opened = crate::chat_store::load(root, &waiting[0].chat_id, &seed)
            .unwrap()
            .expect("the migrated chat opens with the member's own key");
        assert_eq!(opened.title.as_deref(), Some("Old room"));
        assert_eq!(opened.messages.len(), 1);
        assert_eq!(opened.messages[0].text, "was frueher war");
        assert_eq!(pending(root).unwrap(), Vec::new());
    }

    #[test]
    fn a_chat_no_build_can_read_is_dropped_and_named() {
        // A message of one older layout carries ciphertext in a field the model
        // drops, so it reads as empty text. Sealing would replace an unreadable
        // chat with an empty readable one, so it is dropped and named.
        let (dir, _seed) = project();
        let root = dir.path();
        let at = "2026-07-19T00:00:01Z".parse().unwrap();
        let mut chat = Chat::new(
            "cccc0000cccc0000cccc0000cccc0000",
            vec![MemberRef::new("horst@example.com")],
            at,
        );
        chat.messages.push(ChatMessage {
            id: "m1".into(),
            at,
            author: MemberRef::new("horst@example.com"),
            text: String::new(),
            kind: MessageKind::Text,
            delegated_by: None,
            turn_ms: None,
            tool_steps: None,
            tool: None,
            payload: None,
            details: None,
            attempt: 0,
            reason: None,
            parts: Vec::new(),
        });
        crate::chat_ref::save_legacy_chat_for_tests(root, &chat);

        let out = apply(root).unwrap();
        assert!(out.done.is_empty() && out.skipped.is_empty(), "{out:?}");
        assert_eq!(out.dropped.len(), 1);
        assert_eq!(out.dropped[0].chat_id, chat.id);
        assert!(crate::chat_ref::load_chat(root, &chat.id)
            .unwrap()
            .is_none());
        let repo = crate::chat_ref::open_repo(root).unwrap();
        let tip = repo
            .find_commit(repo.refname_to_id(crate::chat_ref::CHATS_REF).unwrap())
            .unwrap();
        assert!(tip.tree().unwrap().get_name(&chat.id).is_none());
        // Still reachable through the ref's own history: the removal commits
        // onto the previous tip rather than rewriting it.
        let before = tip.parent(0).unwrap();
        assert!(before.tree().unwrap().get_name(&chat.id).is_some());
        assert_eq!(pending(root).unwrap(), Vec::new());
        assert_eq!(apply(root).unwrap(), Outcome::default());
    }

    #[test]
    fn running_it_again_changes_nothing() {
        let (dir, _seed) = project();
        let root = dir.path();
        legacy_chat(root, "bbbb0000bbbb0000bbbb0000bbbb0000", "zweimal");
        assert_eq!(apply(root).unwrap().done.len(), 1);
        assert_eq!(apply(root).unwrap(), Outcome::default());
    }
}
