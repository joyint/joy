// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a Planner value means in Joy and the other way round. The tables are
//! the README's.

use chrono::{DateTime, SecondsFormat};
use serde::{Deserialize, Serialize};

use crate::host::{Item, Milestone, Patch};

/// The bucket for items without a milestone.
pub const NO_MILESTONE: &str = "No milestone";

/// What an item says in the fields both sides have, and the two that go to
/// Planner as information only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Values {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub status: String,
    pub priority: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assignees: Vec<String>,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deps: Vec<String>,
}

impl Values {
    pub fn of(item: &Item) -> Values {
        Values {
            title: item.title.clone(),
            description: item.description.clone(),
            status: item.status.clone(),
            priority: item.priority.clone(),
            milestone: item.milestone.clone(),
            assignees: item.assignees.clone(),
            kind: item.kind.clone(),
            deps: item.deps.clone(),
        }
    }
}

/// The fields in which `theirs` differs from `agreed`: as they are now, and as
/// they were.
pub fn changes(agreed: &Values, theirs: &Values) -> (Patch, Patch) {
    let (mut patch, mut base) = (Patch::default(), Patch::default());
    macro_rules! differing {
        ($($field:ident),*) => {
            $(if agreed.$field != theirs.$field {
                patch.$field = Some(theirs.$field.clone());
                base.$field = Some(agreed.$field.clone());
            })*
        };
    }
    differing!(title, description, status, priority, milestone, assignees);
    (patch, base)
}

pub fn is_open(status: &str) -> bool {
    !matches!(status, "closed" | "deferred")
}

/// Planner's progress for a status.
pub fn percent_for(status: &str) -> u8 {
    match status {
        "in-progress" | "review" => 50,
        "closed" | "deferred" => 100,
        _ => 0,
    }
}

/// Planner knows 0, 50 and 100; anything else is read as the nearest.
pub fn nearest_percent(percent: u8) -> u8 {
    match percent {
        0..=24 => 0,
        25..=74 => 50,
        _ => 100,
    }
}

/// The status an item takes when Planner says `percent`. Inside one Planner
/// state the item keeps the status it had.
pub fn status_from_percent(had: &str, percent: u8) -> String {
    let percent = nearest_percent(percent);
    if percent_for(had) == percent {
        return had.to_string();
    }
    match percent {
        0 => "open",
        50 => "in-progress",
        _ => "closed",
    }
    .to_string()
}

/// Planner's number for a priority: 1 urgent, 3 important, 5 medium, 9 low.
pub fn planner_priority(priority: &str) -> u8 {
    match priority {
        "low" => 9,
        "high" => 3,
        "critical" | "extreme" => 1,
        _ => 5,
    }
}

/// The priority an item takes when Planner says `number`. Inside one of
/// Planner's four priorities the item keeps its own.
pub fn priority_from_planner(had: &str, number: u8) -> String {
    let named = |number: u8| match number {
        0..=1 => "critical",
        2..=4 => "high",
        5..=7 => "medium",
        _ => "low",
    };
    if named(planner_priority(had)) == named(number) {
        had.to_string()
    } else {
        named(number).to_string()
    }
}

/// The name of the bucket for items of `milestone`.
pub fn bucket_name(milestone: Option<&str>, milestones: &[Milestone]) -> String {
    milestone
        .and_then(|id| milestones.iter().find(|m| m.id == id))
        .map_or(NO_MILESTONE, |m| &m.title)
        .to_string()
}

/// The line that separates a person's description from Joy's part below it.
pub const JOY_PART: &str = "--- Joy ---";
const ID: &str = "ID: ";
const CLAIMED: &str = "Claimed: ";
const UNTIL: &str = " until ";

/// What Joy's part of a description says about the task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    None,
    /// The task belongs to this item.
    Item(String),
    /// Somebody is making an item of it and has until then, in milliseconds.
    Claimed(u64),
}

pub fn mark_of(text: &str) -> Mark {
    let Some((_, part)) = text.split_once(JOY_PART) else {
        return Mark::None;
    };
    for line in part.lines().map(str::trim) {
        if let Some(id) = line.strip_prefix(ID) {
            return Mark::Item(id.trim().to_string());
        }
        if let Some(claim) = line.strip_prefix(CLAIMED) {
            let until = claim
                .split_once(UNTIL)
                .and_then(|(_, at)| DateTime::parse_from_rfc3339(at.trim()).ok())
                .map_or(0, |at| at.timestamp_millis());
            return Mark::Claimed(u64::try_from(until).unwrap_or(0));
        }
    }
    Mark::None
}

fn with_joy_part(own: Option<&str>, part: &str) -> String {
    match own.map(str::trim_end).filter(|own| !own.is_empty()) {
        Some(own) => format!("{own}\n\n{JOY_PART}\n{part}"),
        None => format!("{JOY_PART}\n{part}"),
    }
}

/// The description as Planner shows it: the item's own, then its id, its type
/// and what it depends on.
pub fn description_for_planner(id: &str, values: &Values) -> String {
    let mut part = format!("{ID}{id}\nType: {}", values.kind);
    if !values.deps.is_empty() {
        part.push_str(&format!("\nDepends on: {}", values.deps.join(", ")));
    }
    with_joy_part(values.description.as_deref(), &part)
}

/// The description of a task that is being made an item.
pub fn claimed_description(own: Option<&str>, token: u64, until: u64) -> String {
    let at = i64::try_from(until)
        .ok()
        .and_then(DateTime::from_timestamp_millis)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Secs, true);
    with_joy_part(own, &format!("{CLAIMED}{token:016x}{UNTIL}{at}"))
}

/// A person's own description out of what Planner holds.
pub fn own_description(text: &str) -> Option<String> {
    let own = text.split(JOY_PART).next().unwrap_or_default().trim_end();
    (!own.is_empty()).then(|| own.to_string())
}

/// The description an item takes when Planner holds `text`: the one it had
/// where Planner shows just that.
pub fn description_from_planner(had: Option<&str>, text: &str) -> Option<String> {
    let own = own_description(text);
    if own == had.and_then(own_description) {
        return had.map(str::to_string);
    }
    own
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_table_holds_in_both_directions() {
        for (status, percent) in [
            ("new", 0),
            ("open", 0),
            ("in-progress", 50),
            ("review", 50),
            ("closed", 100),
            ("deferred", 100),
        ] {
            assert_eq!(percent_for(status), percent, "{status}");
            assert_eq!(status_from_percent(status, percent), status);
        }
        for (had, percent, takes) in [
            ("new", 50, "in-progress"),
            ("open", 100, "closed"),
            ("in-progress", 100, "closed"),
            ("closed", 0, "open"),
            ("in-progress", 0, "open"),
            ("deferred", 50, "in-progress"),
            ("new", 30, "in-progress"),
            ("new", 90, "closed"),
        ] {
            assert_eq!(status_from_percent(had, percent), takes, "{had} {percent}");
        }
    }

    #[test]
    fn the_priority_table_holds_in_both_directions() {
        for (priority, number) in [
            ("low", 9),
            ("medium", 5),
            ("high", 3),
            ("critical", 1),
            ("extreme", 1),
        ] {
            assert_eq!(planner_priority(priority), number, "{priority}");
            assert_eq!(priority_from_planner(priority, number), priority);
        }
        for (had, number, takes) in [
            ("medium", 1, "critical"),
            ("low", 3, "high"),
            ("high", 6, "medium"),
            ("high", 10, "low"),
            ("medium", 7, "medium"),
            ("extreme", 0, "extreme"),
        ] {
            assert_eq!(priority_from_planner(had, number), takes, "{had} {number}");
        }
    }

    fn values(description: Option<&str>) -> Values {
        Values {
            title: "Fix the door".into(),
            description: description.map(str::to_string),
            kind: "task".into(),
            deps: vec!["TP-0002-CD".into()],
            ..Values::default()
        }
    }

    #[test]
    fn the_joy_part_rides_below_the_description_and_comes_off_again() {
        let text = description_for_planner("TP-0001-AB", &values(Some("The hinge squeaks.\n")));
        assert_eq!(
            text,
            "The hinge squeaks.\n\n--- Joy ---\nID: TP-0001-AB\nType: task\nDepends on: TP-0002-CD"
        );
        assert_eq!(
            own_description(&text).as_deref(),
            Some("The hinge squeaks.")
        );
        assert_eq!(mark_of(&text), Mark::Item("TP-0001-AB".into()));
        let bare = description_for_planner("TP-0001-AB", &values(None));
        assert!(bare.starts_with(JOY_PART), "{bare}");
        assert_eq!(own_description(&bare), None);
        assert_eq!(
            own_description("typed in Planner").as_deref(),
            Some("typed in Planner")
        );
        assert_eq!(mark_of("typed in Planner"), Mark::None);
    }

    #[test]
    fn a_description_planner_shows_unchanged_stays_as_the_item_has_it() {
        for had in ["The hinge squeaks.\n", "Above\n--- Joy ---\nbelow"] {
            let text = description_for_planner("TP-0001-AB", &values(Some(had)));
            assert_eq!(
                description_from_planner(Some(had), &text).as_deref(),
                Some(had)
            );
        }
        assert_eq!(
            description_from_planner(Some("old"), "new\n\n--- Joy ---\nID: x").as_deref(),
            Some("new")
        );
        assert_eq!(description_from_planner(Some("old"), ""), None);
    }

    #[test]
    fn a_claim_says_until_when_and_keeps_the_description() {
        let text = claimed_description(Some("Before the weekend."), 7, 1_800_000_000_000);
        assert_eq!(mark_of(&text), Mark::Claimed(1_800_000_000_000));
        assert_eq!(
            own_description(&text).as_deref(),
            Some("Before the weekend.")
        );
        assert_eq!(
            mark_of("--- Joy ---\nClaimed: damaged"),
            Mark::Claimed(0),
            "an unreadable claim holds nobody back"
        );
    }

    #[test]
    fn the_bucket_is_the_milestone_or_the_one_for_items_without() {
        let milestones = [Milestone {
            id: "TP-MS-01".into(),
            title: "Release 1".into(),
        }];
        assert_eq!(bucket_name(None, &milestones), NO_MILESTONE);
        assert_eq!(bucket_name(Some("TP-MS-01"), &milestones), "Release 1");
        assert_eq!(
            bucket_name(Some("TP-MS-09"), &milestones),
            NO_MILESTONE,
            "a milestone the project no longer has counts as none"
        );
    }

    #[test]
    fn only_differing_fields_are_changes() {
        let agreed = values(Some("old"));
        let mut theirs = agreed.clone();
        theirs.description = None;
        let (patch, base) = changes(&agreed, &theirs);
        assert_eq!(
            patch,
            Patch {
                description: Some(None),
                ..Patch::default()
            }
        );
        assert_eq!(base.description, Some(Some("old".into())));
        assert_eq!(base.title, None);
    }
}
