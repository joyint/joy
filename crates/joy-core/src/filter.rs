// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Declarative filter for item listing views.
//!
//! `FilterSpec` is a CLI-free description of "which items should we show".
//! Listing views (ls, board, roadmap) build a spec from their CLI args
//! and call [`apply`] to materialise the matching items. Identity-aware
//! resolution (e.g. `--mine` -> a concrete member ID) lives in the
//! caller; this module only consumes already-resolved values.

use std::collections::HashSet;
use std::str::FromStr;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::model::item::{Item, ItemType, Priority, Status};

/// Declarative item filter. Empty / `None` fields mean "no filter on this
/// dimension". The `all` flag reproduces the historical default that
/// closed and deferred items are hidden unless either `all` is set or a
/// `status` filter explicitly requests them.
#[derive(Debug, Clone, Default)]
pub struct FilterSpec {
    pub parent: Option<String>,
    /// Item-type filter. Empty means "any type". Multiple values OR
    /// together (e.g. `--type story,task` keeps both).
    pub item_type: Vec<ItemType>,
    /// Status filter. Empty means "any status" (subject to the `all`
    /// flag, which hides closed/deferred unless an explicit value is
    /// provided). Multiple values OR together.
    pub status: Vec<Status>,
    /// Priority filter. Empty means "any". Multiple values OR together.
    pub priority: Vec<Priority>,
    pub milestone: Option<String>,
    pub tag: Option<String>,
    pub version: Option<String>,
    pub members: MemberFilter,
    pub blocked: bool,
    /// Only jobs. Jobs live in their own store, so the caller loads that
    /// store when this is set (`board::load_items_for`); here it keeps
    /// the match to items of type job (JOY-02E7-1A).
    pub jobs: bool,
    /// Only items created in this span (JOY-02E9-74).
    pub created: Option<Span>,
    /// Only items last changed in this span.
    pub updated: Option<Span>,
    /// Only items whose `from` falls in this span (JOY-02E9-C5). An item
    /// that says no `from` is not in any span.
    pub from: Option<Span>,
    /// Only items whose `until` falls in this span.
    pub until: Option<Span>,
    /// Include closed and deferred items.
    pub all: bool,
}

/// The two forms a span is written in, named for a person who got one
/// wrong.
pub const SPAN_FORMS: &str = "FROM..TO with dates as YYYY-MM-DD or words like yesterday, fri, +3d (either side may be left out), or a duration like 7d or 2w";

/// A time span an item's `created`, `updated`, `from` or `until` falls
/// in (JOY-02E9-74, JOY-02E9-C5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    /// `FROM..TO`: both days included, either side may be open.
    Between {
        from: Option<Edge>,
        to: Option<Edge>,
    },
    /// The last N days up to the day it is read on, that day included.
    /// It is kept as the duration, so a pinned one moves with the day.
    Last(i64),
}

/// One end of a [`Span::Between`]: a calendar date that stays that date,
/// or a word the reader resolves (`yesterday`, `fri`, `+1w`), kept as the
/// person typed it and read against the day the span is read on, so a
/// pinned `..+1w` moves with the day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edge {
    Day(NaiveDate),
    Word(String),
}

/// Two days that differ in year, month, day and weekday. A text that
/// reads to the same date on both is absolute; one that reads to
/// different dates depends on the day it is read on.
fn probe_days() -> (NaiveDate, NaiveDate) {
    (
        NaiveDate::from_ymd_opt(2001, 1, 15).expect("a valid day"),
        NaiveDate::from_ymd_opt(2002, 2, 20).expect("a valid day"),
    )
}

impl Edge {
    /// Read one end with the reader of dates ([`crate::when::parse_when`]).
    fn read(text: &str) -> Result<Edge, crate::when::ParseWhenError> {
        let (a, b) = probe_days();
        let on_a = crate::when::parse_when(text, a)?;
        let on_b = crate::when::parse_when(text, b)?;
        Ok(if on_a == on_b {
            Edge::Day(on_a.date())
        } else {
            Edge::Word(text.to_string())
        })
    }

    /// The date this end stands for on the day `today`; none if a word
    /// has no reading that day (`29.02` in a year without one).
    fn on(&self, today: NaiveDate) -> Option<NaiveDate> {
        match self {
            Edge::Day(d) => Some(*d),
            Edge::Word(w) => crate::when::parse_when(w, today).ok().map(|w| w.date()),
        }
    }
}

impl std::fmt::Display for Edge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Edge::Day(d) => write!(f, "{d}"),
            Edge::Word(w) => f.write_str(w),
        }
    }
}

/// Read a duration shorthand like `7d` or `2w` as a number of days. This
/// is the one reader of durations: `joy log --since` uses it too.
pub fn parse_days(s: &str) -> Result<i64, String> {
    let s = s.trim();
    if let Some(d) = s.strip_suffix('d') {
        d.parse::<i64>()
            .map_err(|_| format!("invalid duration: {s}"))
    } else if let Some(w) = s.strip_suffix('w') {
        w.parse::<i64>()
            .map(|w| w * 7)
            .map_err(|_| format!("invalid duration: {s}"))
    } else {
        Err(format!("invalid duration format: {s} (use e.g. 7d, 2w)"))
    }
}

impl Span {
    /// True if `moment` falls in the span, read on the day `today`.
    /// Days are local days; words are read against `today`.
    pub fn contains(&self, moment: DateTime<Utc>, today: NaiveDate) -> bool {
        self.contains_in(moment, today, &chrono::Local)
    }

    /// [`Span::contains`] in the zone `tz`: an instant belongs to the
    /// local day it falls on, and `today` is the local day the span is
    /// read on (JOY-02E9-C5).
    pub fn contains_in<Tz: chrono::TimeZone>(
        &self,
        moment: DateTime<Utc>,
        today: NaiveDate,
        tz: &Tz,
    ) -> bool {
        let day = moment.with_timezone(tz).date_naive();
        match self {
            Span::Between { from, to } => {
                let end = |edge: &Option<Edge>| match edge {
                    None => Some(None),
                    Some(e) => e.on(today).map(Some),
                };
                let (Some(lo), Some(hi)) = (end(from), end(to)) else {
                    return false;
                };
                lo.is_none_or(|f| day >= f) && hi.is_none_or(|t| day <= t)
            }
            Span::Last(days) => day >= today - Duration::days(*days) && day <= today,
        }
    }
}

impl FromStr for Span {
    type Err = String;

    /// A span with `..` is `FROM..TO`, each side a date or a word the
    /// reader knows, either side optional. A span without `..` is a
    /// duration alone, digits and `d` or `w` (`7d`, `2w`): the last N
    /// days. So `3d..` starts three days from now, and `3d` alone is the
    /// last three days; a word or a signed offset alone (`+3d`, `fri`)
    /// is neither and is refused.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let refused = |why: &str| format!("cannot read the span '{s}' ({why}): use {SPAN_FORMS}");
        if let Some((from, to)) = s.split_once("..") {
            let edge = |t: &str| -> Result<Option<Edge>, String> {
                let t = t.trim();
                if t.is_empty() {
                    return Ok(None);
                }
                Edge::read(t)
                    .map(Some)
                    .map_err(|_| refused(&format!("{t} is no date")))
            };
            let (from, to) = (edge(from)?, edge(to)?);
            if from.is_none() && to.is_none() {
                return Err(refused("both sides are empty"));
            }
            if let (Some(Edge::Day(f)), Some(Edge::Day(t))) = (&from, &to) {
                if f > t {
                    return Err(refused("FROM is after TO"));
                }
            }
            return Ok(Span::Between { from, to });
        }
        if s.starts_with(|c: char| c.is_ascii_digit()) {
            if let Ok(days) = parse_days(s) {
                return Ok(Span::Last(days));
            }
        }
        Err(refused("neither dates nor a duration"))
    }
}

impl std::fmt::Display for Span {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Span::Between { from, to } => {
                let edge = |e: &Option<Edge>| e.as_ref().map(|e| e.to_string()).unwrap_or_default();
                write!(f, "{}..{}", edge(from), edge(to))
            }
            Span::Last(days) => write!(f, "{days}d"),
        }
    }
}

impl Serialize for Span {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Span {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// Member-based item filter. The default `Any` lets every item through.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MemberFilter {
    /// No member filter.
    #[default]
    Any,
    /// Item matches if at least one assignee's member ID is in this list.
    Specific(Vec<String>),
    /// Item matches only when it has no assignees.
    Unassigned,
    /// Item matches when it has at least one assignee, regardless of who.
    AnyAssigned,
}

/// Apply the spec against `all_items`, returning matching items in input order.
pub fn apply<'a>(all_items: &'a [Item], spec: &FilterSpec) -> Vec<&'a Item> {
    let today = crate::when::today();
    all_items
        .iter()
        .filter(|item| matches_spec(item, spec, all_items, today, &chrono::Local))
        .collect()
}

/// True if `item` passes `spec`. `all_items` is the whole set the item
/// belongs to (parents and dependencies are looked up in it).
pub fn matches(item: &Item, spec: &FilterSpec, all_items: &[Item]) -> bool {
    matches_at(item, spec, all_items, crate::when::today())
}

/// [`matches`] with the day a duration is read on given, so a test can
/// read the same filter on another day.
pub fn matches_at(item: &Item, spec: &FilterSpec, all_items: &[Item], today: NaiveDate) -> bool {
    matches_in(item, spec, all_items, today, &chrono::Local)
}

/// [`matches_at`] with the zone the days are the days of, so a test reads
/// the same filter in a zone east or west of UTC.
pub fn matches_in<Tz: chrono::TimeZone>(
    item: &Item,
    spec: &FilterSpec,
    all_items: &[Item],
    today: NaiveDate,
    tz: &Tz,
) -> bool {
    matches_spec(item, spec, all_items, today, tz)
}

fn matches_spec<Tz: chrono::TimeZone>(
    item: &Item,
    spec: &FilterSpec,
    all_items: &[Item],
    today: NaiveDate,
    tz: &Tz,
) -> bool {
    if spec.jobs && item.item_type != ItemType::Job {
        return false;
    }

    if !spec.all
        && spec.status.is_empty()
        && matches!(item.status, Status::Closed | Status::Deferred)
    {
        return false;
    }

    if let Some(ref parent_id) = spec.parent {
        if item.id != *parent_id && !is_descendant(item, parent_id, all_items) {
            return false;
        }
    }

    if !spec.item_type.is_empty() && !spec.item_type.contains(&item.item_type) {
        return false;
    }

    if !spec.status.is_empty() && !spec.status.contains(&item.status) {
        return false;
    }

    if !spec.priority.is_empty() && !spec.priority.contains(&item.priority) {
        return false;
    }

    if let Some(ref ms) = spec.milestone {
        if effective_milestone(item, all_items) != Some(ms.as_str()) {
            return false;
        }
    }

    if let Some(ref tag) = spec.tag {
        if !item.tags.iter().any(|t| t == tag) {
            return false;
        }
    }

    if let Some(ref version) = spec.version {
        if item.version.as_deref() != Some(version.as_str()) {
            return false;
        }
    }

    match &spec.members {
        MemberFilter::Any => {}
        MemberFilter::Specific(ids) => {
            if !item
                .assignees
                .iter()
                .any(|a| ids.iter().any(|m| a.member.id() == m.as_str()))
            {
                return false;
            }
        }
        MemberFilter::Unassigned => {
            if !item.assignees.is_empty() {
                return false;
            }
        }
        MemberFilter::AnyAssigned => {
            if item.assignees.is_empty() {
                return false;
            }
        }
    }

    if let Some(span) = &spec.created {
        if !span.contains_in(item.created, today, tz) {
            return false;
        }
    }
    if let Some(span) = &spec.updated {
        if !span.contains_in(item.updated, today, tz) {
            return false;
        }
    }

    if let Some(span) = &spec.from {
        if !item
            .from
            .is_some_and(|w| span.contains_in(w.instant_in(crate::when::Role::From, tz), today, tz))
        {
            return false;
        }
    }
    if let Some(span) = &spec.until {
        if !item.until.is_some_and(|w| {
            span.contains_in(w.instant_in(crate::when::Role::Until, tz), today, tz)
        }) {
            return false;
        }
    }

    !(spec.blocked && !item.is_blocked_by(all_items))
}

/// Resolve the milestone an item effectively belongs to: its own, or
/// inherited from its closest ancestor that has one. Returns `None` if
/// no ancestor in the chain declares a milestone.
pub fn effective_milestone<'a>(item: &'a Item, all_items: &'a [Item]) -> Option<&'a str> {
    if let Some(ref ms) = item.milestone {
        return Some(ms.as_str());
    }
    let mut visited = HashSet::new();
    let mut current_parent = item.parent.as_deref();
    while let Some(pid) = current_parent {
        if !visited.insert(pid) {
            break;
        }
        if let Some(parent) = all_items.iter().find(|i| i.id == pid) {
            if let Some(ref ms) = parent.milestone {
                return Some(ms.as_str());
            }
            current_parent = parent.parent.as_deref();
        } else {
            break;
        }
    }
    None
}

/// True if `item` is a descendant of `ancestor_id` in the parent chain.
pub fn is_descendant(item: &Item, ancestor_id: &str, all_items: &[Item]) -> bool {
    let mut visited = HashSet::new();
    let mut current = item.parent.as_deref();
    while let Some(pid) = current {
        if !visited.insert(pid) {
            break;
        }
        if pid == ancestor_id {
            return true;
        }
        current = all_items
            .iter()
            .find(|i| i.id == pid)
            .and_then(|i| i.parent.as_deref());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::item::Assignee;
    use chrono::Utc;

    fn make(id: &str) -> Item {
        let now = Utc::now();
        Item {
            id: id.to_string(),
            title: id.to_string(),
            item_type: ItemType::Task,
            status: Status::New,
            priority: Priority::Medium,
            parent: None,
            assignees: vec![],
            deps: vec![],
            milestone: None,
            from: None,
            until: None,
            tags: vec![],
            capabilities: vec![],
            interaction_level: None,
            effort: None,
            version: None,
            validity: None,
            replaced_by: None,
            created_by: None,
            created: now,
            updated: now,
            updated_by: None,
            description: None,
            crypt_zone: None,
            job: None,
            comments: vec![],
        }
    }

    fn ids(items: &[&Item]) -> Vec<String> {
        items.iter().map(|i| i.id.clone()).collect()
    }

    #[test]
    fn default_spec_hides_closed_and_deferred() {
        let mut a = make("A");
        a.status = Status::Closed;
        let mut b = make("B");
        b.status = Status::Deferred;
        let c = make("C");
        let items = vec![a, b, c];
        let result = apply(&items, &FilterSpec::default());
        assert_eq!(ids(&result), vec!["C"]);
    }

    #[test]
    fn all_flag_includes_closed_and_deferred() {
        let mut a = make("A");
        a.status = Status::Closed;
        let mut b = make("B");
        b.status = Status::Deferred;
        let c = make("C");
        let items = vec![a, b, c];
        let spec = FilterSpec {
            all: true,
            ..Default::default()
        };
        let result = apply(&items, &spec);
        assert_eq!(ids(&result), vec!["A", "B", "C"]);
    }

    #[test]
    fn status_filter_keeps_closed_when_explicitly_requested() {
        let mut a = make("A");
        a.status = Status::Closed;
        let b = make("B");
        let items = vec![a, b];
        let spec = FilterSpec {
            status: vec![Status::Closed],
            ..Default::default()
        };
        let result = apply(&items, &spec);
        assert_eq!(ids(&result), vec!["A"]);
    }

    #[test]
    fn status_filter_with_multiple_values_keeps_any_match() {
        let mut a = make("A");
        a.status = Status::Closed;
        let mut b = make("B");
        b.status = Status::Review;
        let mut c = make("C");
        c.status = Status::Open;
        let items = vec![a, b, c];
        let spec = FilterSpec {
            status: vec![Status::Closed, Status::Review],
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["A", "B"]);
    }

    #[test]
    fn type_filter_matches_exactly() {
        let a = make("A");
        let mut b = make("B");
        b.item_type = ItemType::Bug;
        let items = vec![a, b];
        let spec = FilterSpec {
            item_type: vec![ItemType::Bug],
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["B"]);
    }

    #[test]
    fn type_filter_with_multiple_values() {
        let a = make("A");
        let mut b = make("B");
        b.item_type = ItemType::Bug;
        let mut c = make("C");
        c.item_type = ItemType::Decision;
        let items = vec![a, b, c];
        let spec = FilterSpec {
            item_type: vec![ItemType::Bug, ItemType::Decision],
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["B", "C"]);
    }

    #[test]
    fn priority_filter_matches_exactly() {
        let a = make("A");
        let mut b = make("B");
        b.priority = Priority::Critical;
        let items = vec![a, b];
        let spec = FilterSpec {
            priority: vec![Priority::Critical],
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["B"]);
    }

    #[test]
    fn milestone_filter_matches_own_milestone() {
        let mut a = make("A");
        a.milestone = Some("MS1".to_string());
        let b = make("B");
        let items = vec![a, b];
        let spec = FilterSpec {
            milestone: Some("MS1".to_string()),
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["A"]);
    }

    #[test]
    fn milestone_filter_matches_inherited_from_parent() {
        let mut parent = make("P");
        parent.milestone = Some("MS1".to_string());
        let mut child = make("C");
        child.parent = Some("P".to_string());
        let items = vec![parent, child];
        let spec = FilterSpec {
            milestone: Some("MS1".to_string()),
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["P", "C"]);
    }

    #[test]
    fn tag_filter_matches_when_tag_present() {
        let mut a = make("A");
        a.tags = vec!["frontend".to_string()];
        let b = make("B");
        let items = vec![a, b];
        let spec = FilterSpec {
            tag: Some("frontend".to_string()),
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["A"]);
    }

    #[test]
    fn version_filter_matches_exactly() {
        let mut a = make("A");
        a.version = Some("v0.5.0".to_string());
        let b = make("B");
        let items = vec![a, b];
        let spec = FilterSpec {
            version: Some("v0.5.0".to_string()),
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["A"]);
    }

    fn assigned(id: &str, members: &[&str]) -> Item {
        let mut item = make(id);
        item.assignees = members
            .iter()
            .map(|m| Assignee {
                member: (*m).into(),
                capabilities: vec![],
            })
            .collect();
        item
    }

    #[test]
    fn member_specific_matches_any_listed() {
        let items = vec![
            assigned("A", &["alice@example.com"]),
            assigned("B", &["bob@example.com"]),
            make("C"),
        ];
        let spec = FilterSpec {
            members: MemberFilter::Specific(vec![
                "alice@example.com".to_string(),
                "bob@example.com".to_string(),
            ]),
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["A", "B"]);
    }

    #[test]
    fn member_any_is_default_no_filter() {
        let items = vec![make("A"), assigned("B", &["alice@example.com"])];
        assert_eq!(ids(&apply(&items, &FilterSpec::default())), vec!["A", "B"]);
    }

    #[test]
    fn member_unassigned_excludes_items_with_assignees() {
        let items = vec![make("A"), assigned("B", &["alice@example.com"])];
        let spec = FilterSpec {
            members: MemberFilter::Unassigned,
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["A"]);
    }

    #[test]
    fn member_any_assigned_excludes_items_without_assignees() {
        let items = vec![make("A"), assigned("B", &["alice@example.com"])];
        let spec = FilterSpec {
            members: MemberFilter::AnyAssigned,
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["B"]);
    }

    #[test]
    fn parent_filter_includes_self_and_descendants() {
        let parent = make("P");
        let mut child = make("C");
        child.parent = Some("P".to_string());
        let mut grandchild = make("G");
        grandchild.parent = Some("C".to_string());
        let other = make("O");
        let items = vec![parent, child, grandchild, other];
        let spec = FilterSpec {
            parent: Some("P".to_string()),
            ..Default::default()
        };
        assert_eq!(ids(&apply(&items, &spec)), vec!["P", "C", "G"]);
    }

    #[test]
    fn is_descendant_handles_cycles() {
        let mut a = make("A");
        a.parent = Some("B".to_string());
        let mut b = make("B");
        b.parent = Some("A".to_string());
        let items = vec![a.clone(), b];
        assert!(!is_descendant(&a, "X", &items));
    }

    /// A span read in UTC, so the tests of the days do not depend on the
    /// zone of the machine they run on.
    trait InUtc {
        fn in_utc(&self, moment: DateTime<Utc>, today: NaiveDate) -> bool;
    }

    impl InUtc for Span {
        fn in_utc(&self, moment: DateTime<Utc>, today: NaiveDate) -> bool {
            self.contains_in(moment, today, &Utc)
        }
    }

    // --- spans (JOY-02E9-74) ---------------------------------------------

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        day(y, m, d).and_hms_opt(h, min, 0).unwrap().and_utc()
    }

    #[test]
    fn a_span_of_dates_includes_both_days() {
        let span: Span = "2026-11-01..2026-11-30".parse().unwrap();
        let today = day(2026, 12, 5);
        assert!(span.in_utc(at(2026, 11, 1, 0, 0), today));
        assert!(span.in_utc(at(2026, 11, 30, 23, 59), today));
        assert!(!span.in_utc(at(2026, 10, 31, 23, 59), today));
        assert!(!span.in_utc(at(2026, 12, 1, 0, 0), today));
    }

    #[test]
    fn a_span_may_be_open_on_either_side() {
        let from: Span = "2026-11-01..".parse().unwrap();
        let to: Span = "..2026-11-30".parse().unwrap();
        let today = day(2027, 1, 1);
        assert!(from.in_utc(at(2030, 1, 1, 0, 0), today));
        assert!(!from.in_utc(at(2026, 10, 31, 12, 0), today));
        assert!(to.in_utc(at(2000, 1, 1, 0, 0), today));
        assert!(to.in_utc(at(2026, 11, 30, 23, 59), today));
        assert!(!to.in_utc(at(2026, 12, 1, 0, 0), today));
    }

    #[test]
    fn a_duration_is_the_last_days_up_to_the_day_it_is_read_on() {
        let week: Span = "7d".parse().unwrap();
        assert_eq!(week, Span::Last(7));
        assert_eq!("2w".parse::<Span>().unwrap(), Span::Last(14));
        let today = day(2026, 11, 29);
        assert!(week.in_utc(at(2026, 11, 22, 0, 0), today));
        assert!(week.in_utc(at(2026, 11, 29, 23, 0), today));
        assert!(!week.in_utc(at(2026, 11, 21, 23, 59), today));
    }

    #[test]
    fn a_pinned_duration_moves_with_the_day() {
        // Stored as the duration, read on two days.
        let stored = serde_yaml_ng::to_string(&Span::Last(7)).unwrap();
        assert_eq!(stored.trim(), "7d");
        let span: Span = serde_yaml_ng::from_str(&stored).unwrap();
        let changed = at(2026, 11, 25, 10, 0);
        assert!(span.in_utc(changed, day(2026, 11, 29)));
        assert!(!span.in_utc(changed, day(2026, 12, 10)));
    }

    #[test]
    fn a_span_that_cannot_be_read_names_the_two_forms() {
        for bad in [
            "",
            "..",
            "x..y",
            "2026-13-01..",
            "2026-02-01..2026-01-01",
            "7",
            "7x",
            "abc",
            "-3d",
        ] {
            let err = bad.parse::<Span>().unwrap_err();
            assert!(
                err.contains("FROM..TO") && err.contains("duration"),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn a_span_is_written_as_it_is_read() {
        for text in [
            "2026-11-01..2026-11-30",
            "2026-11-01..",
            "..2026-11-30",
            "14d",
        ] {
            let span: Span = text.parse().unwrap();
            assert_eq!(span.to_string(), text);
        }
    }

    #[test]
    fn the_filter_keeps_items_by_created_and_updated() {
        let mut old = make("OLD");
        old.created = at(2026, 1, 10, 9, 0);
        old.updated = at(2026, 11, 28, 9, 0);
        let mut fresh = make("NEW");
        fresh.created = at(2026, 11, 27, 9, 0);
        fresh.updated = at(2026, 11, 27, 9, 0);
        let items = vec![old, fresh];
        let today = day(2026, 11, 29);
        let ids = |spec: &FilterSpec, today| -> Vec<String> {
            items
                .iter()
                .filter(|i| matches_in(i, spec, &items, today, &Utc))
                .map(|i| i.id.clone())
                .collect()
        };
        let created = FilterSpec {
            created: Some("7d".parse().unwrap()),
            ..Default::default()
        };
        assert_eq!(ids(&created, today), ["NEW"]);
        // The same filter read on a later day finds nothing.
        assert!(ids(&created, day(2026, 12, 20)).is_empty());
        let updated = FilterSpec {
            updated: Some("2026-11-28..".parse().unwrap()),
            ..Default::default()
        };
        assert_eq!(ids(&updated, today), ["OLD"]);
        let both = FilterSpec {
            created: Some("..2026-06-30".parse().unwrap()),
            updated: Some("7d".parse().unwrap()),
            ..Default::default()
        };
        assert_eq!(ids(&both, today), ["OLD"]);
    }

    #[test]
    fn the_filter_keeps_items_by_from_and_until_and_not_those_without() {
        use crate::when::When;
        let mut starts = make("STARTS");
        starts.from = Some(When::Date(day(2026, 12, 1)));
        let mut ends = make("ENDS");
        ends.until = Some(When::DateTime(at(2026, 12, 31, 23, 30)));
        let plain = make("PLAIN");
        let items = vec![starts, ends, plain];
        let today = day(2026, 11, 29);
        let ids = |spec: &FilterSpec| -> Vec<String> {
            items
                .iter()
                .filter(|i| matches_in(i, spec, &items, today, &Utc))
                .map(|i| i.id.clone())
                .collect()
        };
        let from = FilterSpec {
            from: Some("2026-12-01..2026-12-01".parse().unwrap()),
            ..Default::default()
        };
        assert_eq!(ids(&from), ["STARTS"]);
        let until = FilterSpec {
            until: Some("..2026-12-31".parse().unwrap()),
            ..Default::default()
        };
        // The instant on the last day is inside it; an item with no
        // `until` is in no span.
        assert_eq!(ids(&until), ["ENDS"]);
        let next_week = FilterSpec {
            from: Some("7d".parse().unwrap()),
            ..Default::default()
        };
        assert!(ids(&next_week).is_empty());
        // Nothing is derived: no `from` or `until` anywhere means no match.
        let nothing = FilterSpec::default();
        assert_eq!(ids(&nothing).len(), 3);
    }

    // --- words in a span (JOY-02E9-C5) --------------------------------

    /// A span read on `today`, and the days of November it holds.
    fn days_in(text: &str, today: NaiveDate) -> Vec<u32> {
        let span: Span = text.parse().unwrap();
        (1..=30)
            .filter(|d| span.in_utc(at(2026, 11, *d, 12, 0), today))
            .collect()
    }

    #[test]
    fn the_ends_of_a_span_take_the_readers_words() {
        let today = day(2026, 11, 18); // a Wednesday
        assert_eq!(days_in("yesterday..", today), (17..=30).collect::<Vec<_>>());
        assert_eq!(days_in("..tomorrow", today), (1..=19).collect::<Vec<_>>());
        assert_eq!(days_in("today..+1w", today), (18..=25).collect::<Vec<_>>());
        assert_eq!(days_in("-3d..-1d", today), vec![15, 16, 17]);
        assert_eq!(
            days_in("2026-11-10..today", today),
            (10..=18).collect::<Vec<_>>()
        );
        // a weekday is the next such day, never today
        assert_eq!(days_in("..fri", today), (1..=20).collect::<Vec<_>>());
        assert_eq!(days_in("2026-11-05..2026-11-07", today), vec![5, 6, 7]);
    }

    #[test]
    fn a_word_in_a_span_is_read_against_the_day_it_is_shown_on() {
        let span: Span = "yesterday..+1w".parse().unwrap();
        assert_eq!(span.to_string(), "yesterday..+1w");
        let changed = at(2026, 11, 24, 8, 0);
        assert!(span.in_utc(changed, day(2026, 11, 20)));
        assert!(!span.in_utc(changed, day(2026, 12, 15)));
        // an absolute date stays where it is
        let fixed: Span = "2026-11-20..2026-11-30".parse().unwrap();
        assert!(fixed.in_utc(changed, day(2026, 12, 15)));
        // the file keeps the word, not the date
        let stored = serde_yaml_ng::to_string(&span).unwrap();
        assert_eq!(stored.trim(), "yesterday..+1w");
        let back: Span = serde_yaml_ng::from_str(&stored).unwrap();
        assert_eq!(back, span);
    }

    #[test]
    fn a_duration_alone_and_an_offset_in_a_span_are_kept_apart() {
        // `3d` alone: the last three days. `3d..`: from three days ahead.
        assert_eq!("3d".parse::<Span>().unwrap(), Span::Last(3));
        let ahead: Span = "3d..".parse().unwrap();
        assert!(matches!(ahead, Span::Between { .. }));
        let today = day(2026, 11, 18);
        assert!(!ahead.in_utc(at(2026, 11, 20, 0, 0), today));
        assert!(ahead.in_utc(at(2026, 11, 21, 0, 0), today));
        assert!("3d"
            .parse::<Span>()
            .unwrap()
            .in_utc(at(2026, 11, 16, 0, 0), today));
        // a word, a signed offset or a lone date is neither form
        for alone in [
            "yesterday",
            "tomorrow",
            "fri",
            "+3d",
            "-3d",
            "2026-11-01",
            "today",
        ] {
            let err = alone.parse::<Span>().unwrap_err();
            assert!(
                err.contains("FROM..TO") && err.contains("duration"),
                "{alone}: {err}"
            );
        }
    }

    #[test]
    fn what_fits_neither_form_is_refused_naming_both() {
        let err = "soon..later".parse::<Span>().unwrap_err();
        assert_eq!(
            err,
            format!("cannot read the span 'soon..later' (soon is no date): use {SPAN_FORMS}")
        );
        assert!(err.contains("yesterday, fri, +3d"));
        assert!("nonsense"
            .parse::<Span>()
            .unwrap_err()
            .contains("neither dates nor a duration"));
    }

    #[test]
    fn a_short_date_without_a_year_is_a_word_and_a_full_one_stays_put() {
        let span: Span = "04-25..".parse().unwrap();
        assert_eq!(span.to_string(), "04-25..");
        let full: Span = "25.04.2027..".parse().unwrap();
        assert_eq!(full.to_string(), "2027-04-25..");
    }

    // --- local days (JOY-02E9-C5) ---------------------------------------

    fn east() -> chrono::FixedOffset {
        chrono::FixedOffset::east_opt(9 * 3600).unwrap()
    }

    fn west() -> chrono::FixedOffset {
        chrono::FixedOffset::west_opt(8 * 3600).unwrap()
    }

    #[test]
    fn an_instant_belongs_to_the_local_day_it_falls_on() {
        // 1 December 23:30 UTC: still 1 December in the west (15:30), already
        // 2 December in the east (08:30).
        let moment = at(2026, 12, 1, 23, 30);
        let today = day(2026, 12, 5);
        let first: Span = "2026-12-01..2026-12-01".parse().unwrap();
        let second: Span = "2026-12-02..2026-12-02".parse().unwrap();
        assert!(first.contains_in(moment, today, &west()));
        assert!(!first.contains_in(moment, today, &east()));
        assert!(second.contains_in(moment, today, &east()));
        assert!(!second.contains_in(moment, today, &west()));
        // and the minute either side of local midnight
        let before = at(2026, 12, 1, 14, 59); // 23:59 east
        let after = at(2026, 12, 1, 15, 0); // 00:00 east, 2 December
        assert!(first.contains_in(before, today, &east()));
        assert!(!first.contains_in(after, today, &east()));
        assert!(second.contains_in(after, today, &east()));
    }

    #[test]
    fn a_duration_counts_local_days_up_to_the_local_today() {
        let week: Span = "7d".parse().unwrap();
        // today is 10 December in the person's zone; 3 December 08:00 east
        // is 2 December 23:00 UTC: inside in the east, outside in UTC terms
        let moment = at(2026, 12, 2, 23, 0);
        assert!(week.contains_in(moment, day(2026, 12, 10), &east()));
        assert!(!week.contains_in(moment, day(2026, 12, 10), &Utc));
        // a word is read against that local day
        let tomorrow: Span = "tomorrow..".parse().unwrap();
        assert!(tomorrow.contains_in(at(2026, 12, 10, 16, 0), day(2026, 12, 10), &east()));
        assert!(!tomorrow.contains_in(at(2026, 12, 10, 16, 0), day(2026, 12, 10), &west()));
    }

    #[test]
    fn from_and_until_filter_on_the_local_day_of_their_instant() {
        use crate::when::When;
        use chrono::TimeZone;
        let mut ends = make("ENDS");
        // typed as the end of 1 December in the east: 23:59:59 local
        ends.until = Some(When::DateTime(
            Utc.with_ymd_and_hms(2026, 12, 1, 14, 59, 59).unwrap(),
        ));
        let mut ended_west = make("ENDW");
        // typed as the end of 1 December in the west: 23:59:59 local
        ended_west.until = Some(When::DateTime(
            Utc.with_ymd_and_hms(2026, 12, 2, 7, 59, 59).unwrap(),
        ));
        let mut old = make("OLD");
        old.until = Some(When::Date(day(2026, 12, 1))); // a day without a time
        let mut starts = make("STARTS");
        starts.from = Some(When::DateTime(
            Utc.with_ymd_and_hms(2026, 11, 30, 15, 0, 0).unwrap(),
        ));
        let items = vec![ends, ended_west, old, starts];
        let today = day(2026, 12, 5);
        let ids = |spec: &FilterSpec, tz: &chrono::FixedOffset| -> Vec<String> {
            items
                .iter()
                .filter(|i| matches_in(i, spec, &items, today, tz))
                .map(|i| i.id.clone())
                .collect()
        };
        let until = FilterSpec {
            until: Some("2026-12-01..2026-12-01".parse().unwrap()),
            ..Default::default()
        };
        // each of them ends on 1 December where it was typed; seen from the
        // other side of the world ENDW is already 2 December in the east
        assert_eq!(ids(&until, &east()), ["ENDS", "OLD"]);
        assert_eq!(ids(&until, &west()), ["ENDS", "ENDW", "OLD"]);
        let from = FilterSpec {
            from: Some("2026-12-01..2026-12-01".parse().unwrap()),
            ..Default::default()
        };
        assert_eq!(ids(&from, &east()), ["STARTS"]);
        assert!(ids(&from, &west()).is_empty());
    }
}
