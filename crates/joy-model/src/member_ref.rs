// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `MemberRef`: the only way a member identity reaches Joy's output.
//!
//! In anonymous mode the at-rest key is an opaque id (`m-<short>`) that is
//! never user-visible: output resolves it to a name (from `members.yaml`) or
//! the e-mail, and a path that cannot resolve requests authentication.
//! `Display` and, in presentation mode, `Serialize` yield the resolved value;
//! code that needs the raw id calls [`MemberRef::id`]. `joy-core` installs the
//! resolver per command via [`install`].

use std::borrow::Borrow;
use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Marker rendered when an opaque id cannot be resolved because `members.yaml`
/// is not unlocked. Never the raw id.
pub const AUTH_REQUIRED: &str = "<authenticate to view>";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    Value(String),
    /// Anonymous mode, members.yaml not unlocked: request authentication.
    AuthRequired,
}

pub type Resolver = Rc<dyn Fn(&str) -> Resolved>;

thread_local! {
    /// The resolver for the current command. `None` means none is installed
    /// (e.g. a unit test); a `MemberRef` then displays its raw value, which is
    /// the e-mail in open mode.
    static RESOLVER: RefCell<Option<Resolver>> = const { RefCell::new(None) };
    /// Whether serialization emits the resolved value (`--json` output) rather
    /// than the raw at-rest id (on-disk persistence). Defaults to the raw id so
    /// file writes are never corrupted.
    static PRESENTATION: Cell<bool> = const { Cell::new(false) };
}

/// Install the resolver for the current command (call once at dispatch).
pub fn install(resolver: Resolver) {
    RESOLVER.with(|r| *r.borrow_mut() = Some(resolver));
}

pub fn uninstall() {
    RESOLVER.with(|r| *r.borrow_mut() = None);
}

/// Whether serialization is in presentation mode (`--json` output). Lets a
/// `serialize_with` on a map keyed by raw ids resolve its keys for output.
pub fn presentation_active() -> bool {
    PRESENTATION.with(|p| p.get())
}

/// Run `f` with serialization in presentation mode. Used by the `--json`
/// emitter.
pub fn with_presentation<T>(f: impl FnOnce() -> T) -> T {
    PRESENTATION.with(|p| p.set(true));
    let out = f();
    PRESENTATION.with(|p| p.set(false));
    out
}

/// Resolve a raw member string for display: the chokepoint every output helper
/// (e.g. `color::user`) routes through. Handles the event-log form `"<actor>
/// delegated-by:<human>"`. Without a resolver it passes through.
pub fn resolve_str(raw: &str) -> String {
    resolve_for_display(raw)
}

/// Resolve a bare id against the installed resolver; the event-log form
/// `"<actor> delegated-by:<human>"` resolves each side.
fn resolve_for_display(raw: &str) -> String {
    if let Some((actor, human)) = raw.split_once(" delegated-by:") {
        return format!(
            "{} delegated-by:{}",
            resolve_for_display(actor),
            resolve_for_display(human)
        );
    }
    RESOLVER.with(|r| match &*r.borrow() {
        Some(resolve) => match resolve(raw) {
            Resolved::Value(v) => v,
            Resolved::AuthRequired => AUTH_REQUIRED.to_string(),
        },
        // Without a resolver the value passes through: in open mode it is the
        // e-mail.
        None => raw.to_string(),
    })
}

/// Resolve every `@ref` in a text for display: each becomes `@` plus its
/// resolved value, so a line never shows the address or the opaque id. The
/// stored text keeps the refs. A ref is an `@` not inside a word or an address,
/// ending on a word character so a full stop stays outside.
pub fn resolve_mentions(text: &str) -> String {
    fn word(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }
    fn inner(b: u8) -> bool {
        word(b) || matches!(b, b'.' | b'@' | b'+' | b'-')
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut i = 0;
    while i < bytes.len() {
        let starts = bytes[i] == b'@'
            && (i == 0 || !(word(bytes[i - 1]) || matches!(bytes[i - 1], b'.' | b'+' | b'-')))
            && bytes.get(i + 1).is_some_and(|b| word(*b));
        if !starts {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < bytes.len() && inner(bytes[end]) {
            end += 1;
        }
        while !word(bytes[end - 1]) {
            end -= 1;
        }
        out.push_str(&text[last..i]);
        out.push('@');
        out.push_str(&resolve_for_display(&text[i + 1..end]));
        last = end;
        i = end;
    }
    out.push_str(&text[last..]);
    out
}

/// A member identity that resolves to a display value on output and exposes the
/// raw at-rest id only via [`MemberRef::id`].
#[derive(Debug, Clone, Default)]
pub struct MemberRef(String);

impl MemberRef {
    /// Wrap a raw at-rest member key (e-mail in open mode, opaque id in
    /// anonymous mode, an AI member's name). An AI member's legacy form is cut
    /// down to its name here.
    pub fn new(raw: impl Into<String>) -> Self {
        Self(crate::migrations::ai_member_name::read_owned(raw.into()))
    }

    /// The raw at-rest id. Only for internal paths (map lookup, verifier math),
    /// never for output.
    pub fn id(&self) -> &str {
        &self.0
    }

    /// Alias of [`id`](Self::id). Inherent so it shadows the unstable
    /// `str::as_str` reachable through `Deref`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_id(self) -> String {
        self.0
    }

    /// The resolved display value for the current resolver (name, e-mail, or an
    /// auth request). What `Display` renders.
    pub fn display(&self) -> String {
        resolve_for_display(&self.0)
    }
}

impl fmt::Display for MemberRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&resolve_for_display(&self.0))
    }
}

impl From<String> for MemberRef {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}

impl From<&str> for MemberRef {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl Borrow<str> for MemberRef {
    fn borrow(&self) -> &str {
        &self.0
    }
}

// Lets `BTreeMap<MemberRef, _>::get(&string)` and `contains_key(&string)` work
// with a `&String` key.
impl Borrow<String> for MemberRef {
    fn borrow(&self) -> &String {
        &self.0
    }
}

// Deref yields the raw id only where code coerces to `&str`, by convention
// internal use. Output resolves independently of Deref: terminal via
// `Display`/`color::user`, `--json` via `Serialize`.
impl std::ops::Deref for MemberRef {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

// Identity, equality and order are over the raw id (the at-rest key),
// independent of resolution.
impl PartialEq for MemberRef {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for MemberRef {}
impl PartialEq<str> for MemberRef {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}
impl PartialEq<&str> for MemberRef {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}
impl PartialOrd for MemberRef {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for MemberRef {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.cmp(&other.0)
    }
}
impl std::hash::Hash for MemberRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl Serialize for MemberRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Presentation mode (`--json` output) emits the resolved value so an
        // opaque id never leaves Joy; persistence mode (default, all on-disk
        // writes) emits the raw id so files round-trip unchanged.
        if PRESENTATION.with(|p| p.get()) {
            serializer.serialize_str(&resolve_for_display(&self.0))
        } else {
            serializer.serialize_str(&self.0)
        }
    }
}

impl<'de> Deserialize<'de> for MemberRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::new(String::deserialize(deserializer)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A resolver like the anonymous one joy-core installs: a table of display
    /// values, and "authenticate" for anything not in it.
    fn table(entries: &[(&str, &str)]) -> Resolver {
        let map: std::collections::BTreeMap<String, String> = entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Rc::new(move |id: &str| match map.get(id) {
            Some(v) => Resolved::Value(v.clone()),
            None => Resolved::AuthRequired,
        })
    }

    #[test]
    fn without_a_resolver_the_value_passes_through() {
        uninstall();
        assert_eq!(
            MemberRef::new("horst@joydev.com").to_string(),
            "horst@joydev.com"
        );
    }

    #[test]
    fn an_unresolvable_id_asks_for_authentication_and_never_shows_itself() {
        install(table(&[]));
        let shown = MemberRef::new("m-secret").to_string();
        assert_eq!(shown, AUTH_REQUIRED);
        assert!(!shown.contains("m-secret"));
        uninstall();
    }

    #[test]
    fn the_compound_delegated_by_form_resolves_both_sides() {
        install(table(&[
            ("claude", "claude"),
            ("m-human", "human@joydev.com"),
        ]));
        let m = MemberRef::new("claude delegated-by:m-human");
        assert_eq!(m.to_string(), "claude delegated-by:human@joydev.com");
        uninstall();
    }

    #[test]
    fn mentions_in_a_text_resolve_and_the_refs_never_show() {
        install(table(&[("horst@joydev.com", "Horst"), ("vibe", "vibe")]));
        assert_eq!(resolve_mentions("@horst@joydev.com left"), "@Horst left");
        assert_eq!(
            resolve_mentions("@vibe has no API key for @horst@joydev.com."),
            "@vibe has no API key for @Horst."
        );
        let shown = resolve_mentions("@m-7f3a9c left this chat");
        assert_eq!(shown, format!("@{AUTH_REQUIRED} left this chat"));
        assert_eq!(
            resolve_mentions("mail horst@joydev.com @ noon"),
            "mail horst@joydev.com @ noon"
        );
        uninstall();
    }

    #[test]
    fn serializing_persists_the_raw_id_and_presents_the_resolved_one() {
        install(table(&[("m-abc", "horst@joydev.com")]));
        let m = MemberRef::new("m-abc");
        assert_eq!(serde_json::to_string(&m).unwrap(), "\"m-abc\"");
        with_presentation(|| {
            assert_eq!(serde_json::to_string(&m).unwrap(), "\"horst@joydev.com\"");
        });
        uninstall();
    }
}
