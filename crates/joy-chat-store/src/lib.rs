// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Where a sealed chat LIVES: git blobs, trees, and the chats ref.
//!
//! The other half, `joy-chat`, describes what a chat is and can open and seal
//! one; this half knows nothing about keys and everything about storage.

#![deny(clippy::all)]

// Nothing of the developer's shell and session reaches the unit tests of this
// crate.
#[cfg(test)]
joy_test_env::isolate!();

pub mod chat_ref;
pub mod chat_state;
pub mod chat_store;
pub mod chats;
pub mod migrations;
pub mod turn_meta;
pub mod update;
pub mod writer;
