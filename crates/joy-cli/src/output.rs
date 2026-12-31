// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

#![allow(dead_code)]

//! Cross-cutting output mode. Two modes:
//!
//! - `OutputMode::Display`: human-readable; format may change between versions,
//!   CIs must not parse it.
//! - `OutputMode::Json`: envelope `{"version": 1, "data": ...}`; additive-only
//!   between minor versions, breaking changes go through a deprecation cycle.
//!
//! Selected by the global `--json` flag, installed once via [`set_mode`], read
//! via [`mode`], emitted via [`emit`].

use std::sync::atomic::{AtomicU8, Ordering};

use serde::Serialize;

/// Schema version emitted in every JSON envelope. Bump only on
/// breaking changes; additive changes keep the same version.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Display,
    Json,
}

// Process-wide mode, set once at startup. Stored as u8 for AtomicU8.
const MODE_DISPLAY: u8 = 0;
const MODE_JSON: u8 = 1;
static MODE: AtomicU8 = AtomicU8::new(MODE_DISPLAY);

/// Install the output mode for this process. Called from main.rs once.
pub fn set_mode(mode: OutputMode) {
    let v = match mode {
        OutputMode::Display => MODE_DISPLAY,
        OutputMode::Json => MODE_JSON,
    };
    MODE.store(v, Ordering::Relaxed);
}

pub fn mode() -> OutputMode {
    match MODE.load(Ordering::Relaxed) {
        MODE_JSON => OutputMode::Json,
        _ => OutputMode::Display,
    }
}

pub fn is_json() -> bool {
    mode() == OutputMode::Json
}

/// JSON envelope wrapping every machine-readable payload.
#[derive(Serialize)]
pub struct Envelope<T: Serialize> {
    pub version: u32,
    pub data: T,
}

/// Emit `data` as a JSON envelope to stdout, with a trailing newline.
/// Only call this from JSON mode; Display-mode commands keep their
/// existing print paths.
pub fn emit<T: Serialize>(data: T) -> anyhow::Result<()> {
    let envelope = Envelope {
        version: SCHEMA_VERSION,
        data,
    };
    // Serialize in presentation mode so MemberRef fields resolve to name/e-mail
    // (or an auth request) as in the terminal, never a raw opaque id. On-disk
    // writes do not pass here and keep the raw id.
    let s = joy_core::member_ref::with_presentation(|| serde_json::to_string(&envelope))?;
    println!("{s}");
    Ok(())
}

/// A UTC time as a person reads it: local time to the minute. joy keeps every
/// time in UTC and converts only here, when it prints.
pub fn local_minute(t: &chrono::DateTime<chrono::Utc>) -> String {
    t.with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

pub fn local_day(t: &chrono::DateTime<chrono::Utc>) -> String {
    t.with_timezone(&chrono::Local)
        .format("%Y-%m-%d")
        .to_string()
}

/// [`local_minute`] for a stamp as the log holds it; a stamp that does
/// not parse is shown as it is.
pub fn local_minute_of(stamp: &str) -> String {
    stamp
        .parse::<chrono::DateTime<chrono::Utc>>()
        .map(|t| local_minute(&t))
        .unwrap_or_else(|_| stamp.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    #[derive(Serialize)]
    struct Sample {
        id: String,
        count: u32,
    }

    #[test]
    fn envelope_serialises_with_version_and_data() {
        let env = Envelope {
            version: SCHEMA_VERSION,
            data: Sample {
                id: "JOY-0001".to_string(),
                count: 3,
            },
        };
        let s = serde_json::to_string(&env).unwrap();
        assert!(s.contains(r#""version":1"#));
        assert!(s.contains(r#""id":"JOY-0001""#));
        assert!(s.contains(r#""count":3"#));
    }

    #[test]
    fn mode_round_trips() {
        set_mode(OutputMode::Json);
        assert_eq!(mode(), OutputMode::Json);
        assert!(is_json());
        set_mode(OutputMode::Display);
        assert_eq!(mode(), OutputMode::Display);
        assert!(!is_json());
    }
}
