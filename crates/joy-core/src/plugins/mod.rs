// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What joy asks plugins ([`remote`]) and what it gives them of a project
//! ([`project`]), in neutral words. Who answers is registered by the host; this
//! crate loads no plugin itself.

pub mod data;
pub mod files;
pub mod project;
pub mod project_access;
pub mod remote;

/// Why a question or a change got no result. Every text is one sentence for a
/// person.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The person has not allowed the plugin what it needs.
    #[error("{0}")]
    NotAllowed(String),
    /// The project's rules, or the other side, refuse it.
    #[error("{0}")]
    Denied(String),
    /// Nobody is signed in, or the sign-in is spent.
    #[error("{0}")]
    NeedsSignIn(String),
    /// Nobody answered in time.
    #[error("{0}")]
    Unreachable(String),
    #[error("{0}")]
    NotFound(String),
    /// The other side takes no more requests for a while.
    #[error("{0}")]
    TooManyRequests(String),
    /// Somebody else changed the same thing in between.
    #[error("{0}")]
    Conflict(String),
    /// Not possible here, whoever asks.
    #[error("{0}")]
    Unavailable(String),
    /// The value itself is wrong.
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Failed(String),
}

impl Error {
    /// The person refused the plugin on this machine.
    pub fn refused(display: &str, id: &str) -> Error {
        Error::NotAllowed(format!(
            "the plugin {display} is not allowed on this machine; `joy plugins enable {id}` \
             allows it"
        ))
    }

    /// The stable word for logs and `--json`.
    pub fn state(&self) -> &'static str {
        match self {
            Error::NotAllowed(_) => "plugin_not_allowed",
            Error::Denied(_) => "denied",
            Error::NeedsSignIn(_) => "needs_sign_in",
            Error::Unreachable(_) => "offline",
            Error::TooManyRequests(_) => "rate_limited",
            Error::NotFound(_) => "not_found",
            Error::Conflict(_) => "conflict",
            Error::Unavailable(_) => "unavailable",
            Error::Invalid(_) => "invalid",
            Error::Failed(_) => "failed",
        }
    }
}
