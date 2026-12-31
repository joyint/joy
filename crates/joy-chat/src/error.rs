// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What can go wrong while opening or sealing a chat. This crate handles bytes
//! it was handed, so there is no store, repository or network to fail;
//! `joy-core`'s `JoyError` covers those and converts from this one.

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    /// The material at hand does not open what it should: a wrong seed, a
    /// slot for someone else, a tampered blob. Never says WHICH, because
    /// the caller must not learn that either.
    #[error("{0}")]
    Auth(String),
    #[error("{0}")]
    Format(String),
    #[error("chat event: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    /// An attachment above the hard size cap (media in a git ref needs limits):
    /// refused, never silently truncated.
    #[error("attachment of {got} bytes exceeds the {cap} byte cap")]
    AttachmentTooLarge { got: usize, cap: usize },
}

impl ChatError {
    pub fn auth(what: impl Into<String>) -> Self {
        Self::Auth(what.into())
    }
}
