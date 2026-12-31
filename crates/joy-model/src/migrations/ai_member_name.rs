// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Reading the name of an AI member: the one way, for every crate.
//!
//! An AI member is its name (`claude`). The legacy form, a prefix and a suffix
//! around the name, is accepted only where something old is READ (file, chat,
//! token, log, local store) or where a person TYPES it in a chat mention, and
//! is cut down there via [`read`] (or a `de` function on a serde field). Old
//! data is not rewritten; what is written carries the name.
//!
//! A migration applied on read; it lives here because the chat crate must
//! compile for the browser. Only this module knows the legacy form; a test
//! reads the sources of each repository and fails where another spells it.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};

const BEFORE: &str = "ai:";
const AFTER: &str = "@joy";

/// The event log's way to name who an AI member acted for, after its id.
const DELEGATED_BY: &str = " delegated-by:";

pub fn is_legacy(id: &str) -> bool {
    id.starts_with(BEFORE)
}

/// The name in a bare id in the legacy form; anything else as it is.
fn bare(id: &str) -> &str {
    id.strip_prefix(BEFORE)
        .map(|rest| rest.strip_suffix(AFTER).unwrap_or(rest))
        .unwrap_or(id)
}

/// A member as read or mentioned: an AI member's name, whichever form it came
/// in; a person's id as it is. Takes the event log's `<member>
/// delegated-by:<person>` too.
pub fn read(read: &str) -> Cow<'_, str> {
    if !is_legacy(read) {
        return Cow::Borrowed(read);
    }
    match read.split_once(DELEGATED_BY) {
        Some((ai, person)) => Cow::Owned(format!("{}{DELEGATED_BY}{person}", bare(ai))),
        None => Cow::Borrowed(bare(read)),
    }
}

pub fn read_owned(read: String) -> String {
    if is_legacy(&read) {
        self::read(&read).into_owned()
    } else {
        read
    }
}

/// The legacy form of the AI member called `name`: what an old signature or key
/// was made over. Only for holding such a one against what it was made over,
/// never to write anything.
pub fn legacy_form(name: &str) -> String {
    format!("{BEFORE}{name}{AFTER}")
}

/// Read a member (serde `deserialize_with`).
pub fn de<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    String::deserialize(deserializer).map(read_owned)
}

/// Read a member that may be absent (serde `deserialize_with`).
pub fn de_opt<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.map(read_owned))
}

/// Read a list of members (serde `deserialize_with`).
pub fn de_list<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    Ok(Vec::<String>::deserialize(deserializer)?
        .into_iter()
        .map(read_owned)
        .collect())
}

/// Read a map kept by member (serde `deserialize_with`), see [`read_map`].
pub fn de_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<String, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    Ok(read_map(BTreeMap::<String, V>::deserialize(deserializer)?))
}

/// A map kept by member with every AI member under its name. Where one AI
/// member stands in it in both forms, the entry under the name wins.
pub fn read_map<V>(read: BTreeMap<String, V>) -> BTreeMap<String, V> {
    if !read.keys().any(|key| is_legacy(key)) {
        return read;
    }
    let mut out = BTreeMap::new();
    let mut older = Vec::new();
    for (key, value) in read {
        if is_legacy(&key) {
            older.push((read_owned(key), value));
        } else {
            out.insert(key, value);
        }
    }
    for (key, value) in older {
        out.entry(key).or_insert(value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_legacy_form_is_cut_down_to_the_name() {
        assert_eq!(read("ai:claude@joy"), "claude");
        assert_eq!(read("claude"), "claude");
        assert_eq!(read("horst@joydev.com"), "horst@joydev.com");
        assert_eq!(read("m-1234"), "m-1234");
    }

    #[test]
    fn the_event_logs_compound_form_keeps_its_person() {
        assert_eq!(
            read("ai:claude@joy delegated-by:horst@joydev.com"),
            "claude delegated-by:horst@joydev.com"
        );
        assert_eq!(
            read("claude delegated-by:horst@joydev.com"),
            "claude delegated-by:horst@joydev.com"
        );
    }

    #[test]
    fn a_member_reference_never_holds_the_legacy_form() {
        use crate::MemberRef;
        assert_eq!(MemberRef::new("ai:claude@joy").id(), "claude");
        assert_eq!(MemberRef::from("ai:vibe@joy").id(), "vibe");
        let read: Vec<MemberRef> =
            serde_json::from_str(r#"["ai:vibe@joy","vibe","a@b.c"]"#).unwrap();
        let ids: Vec<&str> = read.iter().map(MemberRef::id).collect();
        assert_eq!(ids, ["vibe", "vibe", "a@b.c"]);
    }

    #[test]
    fn a_legacy_form_that_slipped_through_is_never_a_person() {
        assert!(crate::is_ai_member("ai:claude@joy"));
    }

    #[test]
    fn the_legacy_form_of_a_name_reads_back_as_the_name() {
        assert_eq!(legacy_form("claude"), "ai:claude@joy");
        assert_eq!(read(&legacy_form("reviewer")), "reviewer");
    }

    #[test]
    fn a_map_holds_each_ai_member_once_and_the_name_wins() {
        let read: BTreeMap<String, u8> = [
            ("ai:vibe@joy".to_string(), 1),
            ("vibe".to_string(), 2),
            ("ai:claude@joy".to_string(), 3),
            ("horst@joydev.com".to_string(), 4),
        ]
        .into();
        let kept = read_map(read);
        assert_eq!(kept.len(), 3);
        assert_eq!(kept["vibe"], 2);
        assert_eq!(kept["claude"], 3);
        assert_eq!(kept["horst@joydev.com"], 4);
    }
}
