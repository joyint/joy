// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Legacy `<cid>/meta.yaml + messages/` becomes the sealed `keys/ + log/`. A
//! legacy chat is absent in the apps (their transport serves only the sealed
//! shape) and lies in the clear on the forge.
//!
//! No key is needed: sealing wraps the epoch key for the members' public keys,
//! so whoever holds the repository can convert a chat without being able to
//! open it.

use std::path::Path;

use joy_core::error::JoyError;

use super::{Applied, Dropped, Outcome, Pending, Skipped};

const WHAT: &str = "seal the chat into keys/ + log/";
const CANNOT: &str =
    "written with the per-message encryption no build reads any more; dropped from the chat ref";

/// The legacy chats, found without a key: the old reader only ever
/// answers for a `meta.yaml` subtree, and a sealed chat has none.
fn legacy(root: &Path) -> Result<Vec<joy_chat::model::chat::Chat>, JoyError> {
    crate::chat_ref::load_chats(root)
}

/// Whether a legacy chat can be converted. Messages of one older layout carry
/// ciphertext in an `enc` field the model drops, so they read as empty text;
/// sealing would replace an unreadable chat with an empty readable one. Such a
/// chat is dropped and named.
fn readable(chat: &joy_chat::model::chat::Chat) -> bool {
    !chat.messages.iter().any(|m| m.text.is_empty())
}

/// The writer tag a migration seals under: a fixed tag, as a migration is
/// nobody in particular. `seal` only marks who wrote with it; recipients are
/// wrapped with their public keys, so nothing is protected by this value.
const MIGRATION_WRITER: [u8; 32] = [0x6d; 32];

pub(super) fn pending(root: &Path) -> Result<Vec<Pending>, JoyError> {
    Ok(legacy(root)?
        .into_iter()
        .map(|chat| Pending {
            chat_id: chat.id,
            what: WHAT,
        })
        .collect())
}

pub(super) fn apply(root: &Path) -> Result<Outcome, JoyError> {
    let mut done = Vec::new();
    let mut skipped = Vec::new();
    let mut dropped = Vec::new();
    for chat in legacy(root)? {
        if !readable(&chat) {
            // Nobody can read it and nobody ever will: the key material for
            // that shape is gone from the model. `remove_chat` commits onto the
            // previous tip, so the bytes stay reachable through this ref's own
            // history.
            crate::chat_ref::remove_chat(root, &chat.id)?;
            dropped.push(Dropped {
                chat_id: chat.id,
                why: CANNOT.to_string(),
            });
            continue;
        }
        let id = chat.id.clone();
        match crate::chat_store::save(root, &chat, &MIGRATION_WRITER) {
            Ok(()) => done.push(Applied {
                chat_id: id,
                what: WHAT,
            }),
            // A project with no member key at all cannot be sealed for
            // anyone; the chat stays as it is rather than half-converted.
            Err(e) => skipped.push(Skipped {
                chat_id: id,
                why: e.to_string(),
            }),
        }
    }
    Ok(Outcome {
        done,
        skipped,
        dropped,
    })
}
