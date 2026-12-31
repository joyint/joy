// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Who is behind this process.
//!
//! Every joy host decides ONCE, at its entry point, whether a person can answer
//! a question: the CLI in `cli_main`, the desktop for a foreground action, the
//! platform never. The engine takes it as a parameter and never reads the
//! environment again.
//!
//! It is not a TTY test: `joy_process::headless()` is false on every unix host.
//! This is the one host kind in the tree; `joy_core::vcs::HostKind` re-exports
//! it.

/// The three hosts joy runs under.
///
/// [`HostKind::Background`] is the default: a host that says nothing gets the
/// careful behaviour (refuse by name, never wait for an answer nobody is there
/// to give).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostKind {
    /// A person typed this command and is watching the terminal.
    Interactive,
    /// No person: a hook, a worker, a server. The default: a host that has not
    /// said who it is is never handed a prompt that nobody will answer.
    #[default]
    Background,
    /// An agent acting under a live delegation session. Never asked anything
    /// either: the person is not watching this process.
    Delegated,
}

impl HostKind {
    /// The kind of THIS process, decided once by its entry point. `terminal` is
    /// the host's answer to "can I ask a person here?" (CLI: stdin and stdout
    /// are a terminal and not `--json`). A live `JOY_SESSION` wins: an agent
    /// that owns a terminal is still an agent.
    pub fn detect(terminal: bool) -> Self {
        if delegation_session_is_live() {
            HostKind::Delegated
        } else if terminal {
            HostKind::Interactive
        } else {
            HostKind::Background
        }
    }

    pub fn may_ask(self) -> bool {
        matches!(self, HostKind::Interactive)
    }

    /// Whether joy may raise a question a person has to answer:
    /// [`HostKind::may_ask`] under the name the prompt rule uses. Joy's own
    /// passphrase question, its host key question and the helper runner's
    /// interactive bound all hang off it.
    pub fn may_prompt(self) -> bool {
        self.may_ask()
    }

    /// The word the plugin protocol and the logs use: the value of
    /// `--host-kind` for a plugin call and the word in an error detail.
    pub fn as_str(self) -> &'static str {
        match self {
            HostKind::Interactive => "interactive",
            HostKind::Background => "background",
            HostKind::Delegated => "delegated",
        }
    }

    /// The word back, `None` for anything else. A misspelled kind is never
    /// defaulted to `Interactive`.
    pub fn from_word(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "interactive" => Some(HostKind::Interactive),
            "background" => Some(HostKind::Background),
            "delegated" => Some(HostKind::Delegated),
            _ => None,
        }
    }
}

impl std::fmt::Display for HostKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

static PROCESS_HOST: std::sync::OnceLock<HostKind> = std::sync::OnceLock::new();

/// Record the host kind of this process; called once by each host's entry point
/// (joy-cli in `cli_main`, the desktop when it starts an action, never the
/// platform: it stays `Background`). A second call is ignored, so library code
/// cannot make a process believe a person is present.
pub fn set_process_host(kind: HostKind) {
    let _ = PROCESS_HOST.set(kind);
}

/// The host kind of this process. [`HostKind::Background`] until an entry
/// point said otherwise, which is the careful answer for every caller
/// that never decided.
pub fn process_host() -> HostKind {
    PROCESS_HOST.get().copied().unwrap_or_default()
}

static WINDOW_THREAD: std::sync::OnceLock<std::thread::ThreadId> = std::sync::OnceLock::new();

/// A window host names its window thread once, from that thread (the desktop at
/// setup). Slow work (a forge connector call, a launcher check) on it holds the
/// window still; [`warn_if_window_thread`] makes that visible.
pub fn mark_window_thread() {
    let _ = WINDOW_THREAD.set(std::thread::current().id());
}

/// Warn when slow work runs on the window's thread ([`mark_window_thread`]).
/// `work` names the kind of work, never anything it is about.
pub fn warn_if_window_thread(work: &str) {
    if WINDOW_THREAD.get() == Some(&std::thread::current().id()) {
        tracing::warn!(
            work,
            "slow work ran on the window's thread and held the window"
        );
    }
}

/// Whether `JOY_SESSION` names a delegation session that is still alive.
/// A leftover or malformed value is not a delegation: it makes the process
/// no less interactive than it already was.
fn delegation_session_is_live() -> bool {
    let Some(value) = std::env::var("JOY_SESSION").ok().filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some((sid, _, _)) = crate::auth::session::parse_session_env_full(&value) else {
        return false;
    };
    matches!(
        crate::auth::session::load_session_by_id(&sid),
        Ok(Some(session)) if session.claims.expires > chrono::Utc::now()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_without_a_session_is_interactive() {
        // Without JOY_SESSION the terminal answer decides, and only it; a shell
        // that carries a session skips this case.
        if std::env::var_os("JOY_SESSION").is_some() {
            return;
        }
        assert_eq!(HostKind::detect(true), HostKind::Interactive);
        assert_eq!(HostKind::detect(false), HostKind::Background);
    }

    #[test]
    fn the_default_host_asks_nobody() {
        assert_eq!(HostKind::default(), HostKind::Background);
        assert!(!HostKind::default().may_ask());
        assert!(HostKind::Interactive.may_ask());
        assert!(!HostKind::Delegated.may_ask());
    }

    #[test]
    fn only_an_interactive_host_may_be_asked() {
        assert!(HostKind::Interactive.may_prompt());
        assert!(!HostKind::Background.may_prompt());
        assert!(!HostKind::Delegated.may_prompt());
        assert!(!HostKind::default().may_prompt());
    }

    #[test]
    fn the_wire_word_round_trips_and_nothing_else_parses() {
        for kind in [
            HostKind::Interactive,
            HostKind::Background,
            HostKind::Delegated,
        ] {
            assert_eq!(HostKind::from_word(kind.as_str()), Some(kind));
            assert_eq!(kind.to_string(), kind.as_str());
        }
        assert_eq!(
            HostKind::from_word("  Delegated "),
            Some(HostKind::Delegated)
        );
        assert_eq!(HostKind::from_word("interactiv"), None);
        assert_eq!(HostKind::from_word(""), None);
    }
}
