// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a chat IS: its model, its events, and the crypto that seals them.
//! Everything here is pure (no git, file system or network), so the same code
//! runs natively for the CLI and as WebAssembly in the app's webview. Storage
//! lives in `joy-chat-store` and never sees a key.

#![deny(clippy::all)]
#![forbid(unsafe_code)]

// Nothing of the developer's shell and session reaches the unit tests of this
// crate.
#[cfg(test)]
joy_test_env::isolate!();

pub mod chat_events;
pub mod chat_seal;
pub mod chat_wrap;
pub mod error;
pub mod invitation;
pub mod mentions;
pub mod model;
pub mod sealed;
pub mod turns;

pub use error::ChatError;
