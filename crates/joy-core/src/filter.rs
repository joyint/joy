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
    /// Include closed and deferred items.
    pub all: bool,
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
    all_items
        .iter()
        .filter(|item| matches_spec(item, spec, all_items))
        .collect()
}

/// True if `item` passes `spec`. `all_items` is the whole set the item
/// belongs to (parents and dependencies are looked up in it).
pub fn matches(item: &Item, spec: &FilterSpec, all_items: &[Item]) -> bool {
    matches_spec(item, spec, all_items)
}

fn matches_spec(item: &Item, spec: &FilterSpec, all_items: &[Item]) -> bool {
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
}
