// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The base board (JOY-02E7-1A, ADR JI-01AA-CE).
//!
//! A board is a name, what its groups are formed by, the groups
//! shown and their order, a pinned filter, and how it is laid
//! out. [`group`] turns items into groups; every front end draws from
//! that one grouping.
//!
//! The fixed boards (`kanban`, `roadmap`, `jobs`, `decisions`, `ideas`) are
//! definitions in code with reserved names, never files.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::JoyError;
use crate::filter::{self, FilterSpec};
use crate::items;
use crate::model::item::{Item, ItemType};

/// Name of the fixed board of items by status.
pub const KANBAN: &str = "kanban";
/// Name of the fixed board of items by milestone.
pub const ROADMAP: &str = "roadmap";
/// Name of the fixed board of jobs by status.
pub const JOBS: &str = "jobs";
/// Name of the fixed board of decisions by validity.
pub const DECISIONS: &str = "decisions";
/// Name of the fixed board of ideas by status.
pub const IDEAS: &str = "ideas";

/// The names no saved board may take.
pub const RESERVED_NAMES: &[&str] = &[KANBAN, ROADMAP, JOBS, DECISIONS, IDEAS];

/// True if `name` is the name of a fixed board (case does not matter).
pub fn is_reserved(name: &str) -> bool {
    RESERVED_NAMES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(name))
}

/// The attribute a board forms its groups by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupBy {
    Status,
    Type,
    Priority,
    Assignee,
    Milestone,
    Tag,
    Validity,
}

impl GroupBy {
    pub const ALL: &'static [GroupBy] = &[
        GroupBy::Status,
        GroupBy::Type,
        GroupBy::Priority,
        GroupBy::Assignee,
        GroupBy::Milestone,
        GroupBy::Tag,
        GroupBy::Validity,
    ];

    /// True if a board grouped by this attribute lists closed and
    /// deferred items on its own: status has closed and deferred as
    /// groups, and a decision that is closed and accepted belongs on the
    /// validity board. Every other board hides them unless asked.
    pub fn lists_closed(self) -> bool {
        matches!(self, GroupBy::Status | GroupBy::Validity)
    }
}

impl std::fmt::Display for GroupBy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            GroupBy::Status => "status",
            GroupBy::Type => "type",
            GroupBy::Priority => "priority",
            GroupBy::Assignee => "assignee",
            GroupBy::Milestone => "milestone",
            GroupBy::Tag => "tag",
            GroupBy::Validity => "validity",
        })
    }
}

impl FromStr for GroupBy {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        GroupBy::ALL
            .iter()
            .copied()
            .find(|g| g.to_string() == s.to_lowercase())
            .ok_or_else(|| {
                format!("unknown group: {s} (use: status, type, priority, assignee, milestone, tag, validity)")
            })
    }
}

/// How the groups of a board stand to each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Direction {
    /// Side by side, like columns.
    SideBySide,
    /// Below each other, like sections.
    Below,
}

/// How the items inside a group are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Nesting {
    Flat,
    /// A child stands under its parent.
    ByParent,
}

/// A board definition.
#[derive(Debug, Clone)]
pub struct Board {
    pub name: String,
    pub group_by: GroupBy,
    /// The values shown as groups, in order. Empty shows every value
    /// there is: all values of status, type, priority and validity in
    /// their natural order, the known milestones in project order, and
    /// the assignees and tags found on the items, sorted.
    pub groups: Vec<String>,
    /// The filter the board fixes. What a person filters on top of it
    /// narrows further and never widens it.
    pub filter: FilterSpec,
    pub direction: Direction,
    pub nesting: Nesting,
}

impl Board {
    /// The fixed board called `name`, if there is one.
    pub fn fixed(name: &str) -> Option<Board> {
        match name.to_lowercase().as_str() {
            KANBAN => Some(Board::kanban()),
            ROADMAP => Some(Board::roadmap()),
            JOBS => Some(Board::jobs()),
            DECISIONS => Some(Board::decisions()),
            IDEAS => Some(Board::ideas()),
            _ => None,
        }
    }

    /// All fixed boards.
    pub fn fixed_boards() -> Vec<Board> {
        vec![
            Board::kanban(),
            Board::roadmap(),
            Board::ideas(),
            Board::decisions(),
            Board::jobs(),
        ]
    }

    /// Items by status.
    pub fn kanban() -> Board {
        Board {
            name: KANBAN.into(),
            group_by: GroupBy::Status,
            groups: STATUS_VALUES.iter().map(|s| s.to_string()).collect(),
            filter: pinned_all(),
            direction: Direction::SideBySide,
            nesting: Nesting::Flat,
        }
    }

    /// Items by milestone, below each other, nested by parent.
    pub fn roadmap() -> Board {
        Board {
            name: ROADMAP.into(),
            group_by: GroupBy::Milestone,
            groups: Vec::new(),
            filter: pinned_all(),
            direction: Direction::Below,
            nesting: Nesting::ByParent,
        }
    }

    /// Jobs by status.
    pub fn jobs() -> Board {
        Board {
            name: JOBS.into(),
            group_by: GroupBy::Status,
            groups: STATUS_VALUES.iter().map(|s| s.to_string()).collect(),
            filter: FilterSpec {
                jobs: true,
                ..pinned_all()
            },
            direction: Direction::SideBySide,
            nesting: Nesting::Flat,
        }
    }

    /// Decisions by validity. A decision with no stored validity is
    /// proposed ([`Item::effective_validity`]) and stands in that group.
    pub fn decisions() -> Board {
        Board {
            name: DECISIONS.into(),
            group_by: GroupBy::Validity,
            groups: VALIDITY_VALUES.iter().map(|s| s.to_string()).collect(),
            filter: FilterSpec {
                item_type: vec![ItemType::Decision],
                ..pinned_all()
            },
            direction: Direction::SideBySide,
            nesting: Nesting::Flat,
        }
    }

    /// Ideas by status.
    pub fn ideas() -> Board {
        Board {
            name: IDEAS.into(),
            group_by: GroupBy::Status,
            groups: STATUS_VALUES.iter().map(|s| s.to_string()).collect(),
            filter: FilterSpec {
                item_type: vec![ItemType::Idea],
                ..pinned_all()
            },
            direction: Direction::SideBySide,
            nesting: Nesting::Flat,
        }
    }

    /// The items the board shows: those that pass the pinned filter and
    /// the free filter `free` on top of it.
    pub fn select<'a>(&self, all_items: &'a [Item], free: &FilterSpec) -> Vec<&'a Item> {
        all_items
            .iter()
            .filter(|i| {
                filter::matches(i, &self.filter, all_items) && filter::matches(i, free, all_items)
            })
            .collect()
    }
}

/// A pinned filter that fixes nothing but lets closed and deferred
/// items through: the groups of a board decide what is shown.
fn pinned_all() -> FilterSpec {
    FilterSpec {
        all: true,
        ..Default::default()
    }
}

/// Load the items a board draws from: the jobs when its pinned filter
/// says jobs, the project's items otherwise.
pub fn load_items_for(root: &Path, board: &Board) -> Result<Vec<Item>, JoyError> {
    if board.filter.jobs {
        items::load_jobs(root)
    } else {
        items::load_items(root)
    }
}

const STATUS_VALUES: &[&str] = &["new", "open", "in-progress", "review", "closed", "deferred"];
const TYPE_VALUES: &[&str] = &[
    "epic", "story", "task", "bug", "rework", "decision", "idea", "job",
];
const PRIORITY_VALUES: &[&str] = &["low", "medium", "high", "critical", "extreme"];
const VALIDITY_VALUES: &[&str] = &["proposed", "accepted", "rejected", "replaced", "retired"];

/// The values a board grouped by `group_by` may name, where the
/// attribute has a fixed list: status, type, priority and validity.
/// Milestones, assignees and tags are open (JOY-02E8-AC).
pub fn allowed_groups(group_by: GroupBy) -> Option<&'static [&'static str]> {
    match group_by {
        GroupBy::Status => Some(STATUS_VALUES),
        GroupBy::Type => Some(TYPE_VALUES),
        GroupBy::Priority => Some(PRIORITY_VALUES),
        GroupBy::Validity => Some(VALIDITY_VALUES),
        GroupBy::Milestone | GroupBy::Assignee | GroupBy::Tag => None,
    }
}

/// One group of a board.
#[derive(Debug, Clone)]
pub struct Group<'a> {
    /// The value this group stands for. `None` is the group of items
    /// with no shown value; it comes first.
    pub value: Option<String>,
    pub items: Vec<&'a Item>,
    /// Items in the group that are not closed or deferred.
    pub open: usize,
    /// Items in the group that are closed or deferred.
    pub closed: usize,
}

impl Group<'_> {
    fn new(value: Option<String>) -> Self {
        Group {
            value,
            items: Vec::new(),
            open: 0,
            closed: 0,
        }
    }

    fn push<'b>(group: &mut Group<'b>, item: &'b Item) {
        if item.is_active() {
            group.open += 1;
        } else {
            group.closed += 1;
        }
        group.items.push(item);
    }
}

/// The values `item` has for the attribute. Empty means none. A child
/// without a milestone of its own has its parent's.
pub fn values_of(group_by: GroupBy, item: &Item, all_items: &[Item]) -> Vec<String> {
    match group_by {
        GroupBy::Status => vec![item.status.to_string()],
        GroupBy::Type => vec![item.item_type.to_string()],
        GroupBy::Priority => vec![item.priority.to_string()],
        GroupBy::Assignee => {
            let mut ids: Vec<String> = Vec::new();
            for a in &item.assignees {
                let id = a.member.id().to_string();
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        }
        GroupBy::Milestone => filter::effective_milestone(item, all_items)
            .map(|m| vec![m.to_string()])
            .unwrap_or_default(),
        GroupBy::Tag => {
            let mut tags: Vec<String> = Vec::new();
            for t in &item.tags {
                if !tags.contains(t) {
                    tags.push(t.clone());
                }
            }
            tags
        }
        GroupBy::Validity => item
            .effective_validity()
            .map(|v| vec![v.to_string()])
            .unwrap_or_default(),
    }
}

/// Form the groups of `board` from `items`.
///
/// `all_items` is the set the items come from (a milestone is inherited
/// from a parent found there). `known` is the order of the milestones
/// of the project; it only matters for a milestone board whose values
/// are empty.
///
/// The group of items with no shown value comes first and is left out
/// while it is empty. Every other shown value is a group, empty or not.
/// Wherever an attribute can hold several values on one item (tags,
/// assignees), the item stands in every shown group it matches.
pub fn group<'a>(
    board: &Board,
    items: &[&'a Item],
    all_items: &'a [Item],
    known: &[String],
) -> Vec<Group<'a>> {
    let per_item: Vec<Vec<String>> = items
        .iter()
        .map(|i| values_of(board.group_by, i, all_items))
        .collect();

    let shown: Vec<String> = if board.groups.is_empty() {
        natural_values(board.group_by, &per_item, known)
    } else {
        board.groups.clone()
    };

    let mut first = Group::new(None);
    let mut groups: Vec<Group<'a>> = shown.iter().map(|v| Group::new(Some(v.clone()))).collect();

    for (item, values) in items.iter().zip(&per_item) {
        let mut placed = false;
        for (slot, shown_value) in groups.iter_mut().zip(&shown) {
            if values.contains(shown_value) {
                Group::push(slot, item);
                placed = true;
            }
        }
        if !placed {
            Group::push(&mut first, item);
        }
    }

    if first.items.is_empty() {
        groups
    } else {
        let mut out = Vec::with_capacity(groups.len() + 1);
        out.push(first);
        out.extend(groups);
        out
    }
}

/// Every value of the attribute, in its natural order.
fn natural_values(group_by: GroupBy, per_item: &[Vec<String>], known: &[String]) -> Vec<String> {
    let fixed = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
    match group_by {
        GroupBy::Status => fixed(STATUS_VALUES),
        GroupBy::Type => fixed(TYPE_VALUES),
        GroupBy::Priority => fixed(PRIORITY_VALUES),
        GroupBy::Validity => fixed(VALIDITY_VALUES),
        GroupBy::Milestone => {
            // Known milestones in project order, then ids that items
            // refer to but no milestone file exists for, sorted.
            let mut out: Vec<String> = known.to_vec();
            let have: HashSet<&str> = known.iter().map(|s| s.as_str()).collect();
            let extra: BTreeSet<&String> = per_item
                .iter()
                .flatten()
                .filter(|v| !have.contains(v.as_str()))
                .collect();
            out.extend(extra.into_iter().cloned());
            out
        }
        GroupBy::Assignee | GroupBy::Tag => per_item
            .iter()
            .flatten()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect(),
    }
}

/// Every value a board with no listed values shows for `group_by`, in
/// the order its groups stand in: the fixed lists in their order, the
/// milestones in `known` (plus ids items refer to), and the assignees and
/// tags found on `items`, sorted.
pub fn all_groups(group_by: GroupBy, items: &[Item], known: &[String]) -> Vec<String> {
    let per_item: Vec<Vec<String>> = items
        .iter()
        .map(|i| values_of(group_by, i, items))
        .collect();
    natural_values(group_by, &per_item, known)
}

/// An item in a nested group with the items nested under it.
#[derive(Debug, Clone)]
pub struct Node<'a> {
    pub item: &'a Item,
    /// The item is only here as an ancestor of one that is in the group.
    pub context: bool,
    pub children: Vec<Node<'a>>,
}

/// Nest the items of one group by parent. An ancestor that is not in
/// the group is pulled in as context so the hierarchy stays visible;
/// roots and children keep the order of `items`, context after them in
/// the order of `all_items`.
pub fn nest<'a>(items: &[&'a Item], all_items: &'a [Item]) -> Vec<Node<'a>> {
    nest_with(items, all_items, false)
}

/// [`nest`] with the children of the group's items as well: a child that
/// is not in the group (another status, another value) stands under its
/// parent as context, so a tile with children can be opened in place
/// whatever group its children belong to. The ancestors come as in
/// [`nest`]; the other children of an ancestor that is only context do not.
pub fn nest_family<'a>(items: &[&'a Item], all_items: &'a [Item]) -> Vec<Node<'a>> {
    nest_with(items, all_items, true)
}

fn nest_with<'a>(items: &[&'a Item], all_items: &'a [Item], with_children: bool) -> Vec<Node<'a>> {
    let in_group: HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    let mut visible: HashSet<&str> = in_group.clone();
    let mut context: HashSet<&str> = HashSet::new();
    let mut walk: Vec<&Item> = items.to_vec();
    while let Some(item) = walk.pop() {
        if let Some(pid) = item.parent.as_deref() {
            if !visible.contains(pid) {
                if let Some(ancestor) = all_items.iter().find(|i| i.id == pid) {
                    visible.insert(ancestor.id.as_str());
                    context.insert(ancestor.id.as_str());
                    walk.push(ancestor);
                }
            }
        }
    }
    if with_children {
        // the descendants of the group's own items, whatever their group
        let mut down: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        while let Some(id) = down.pop() {
            for child in all_items.iter().filter(|c| c.parent.as_deref() == Some(id)) {
                if visible.insert(child.id.as_str()) {
                    context.insert(child.id.as_str());
                    down.push(child.id.as_str());
                }
            }
        }
    }

    let mut expanded: Vec<&'a Item> = items.to_vec();
    expanded.extend(all_items.iter().filter(|i| context.contains(i.id.as_str())));

    let ids: HashSet<&str> = expanded.iter().map(|i| i.id.as_str()).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    expanded
        .iter()
        .filter(|i| match i.parent.as_deref() {
            None => true,
            Some(pid) => !ids.contains(pid),
        })
        .map(|root| build_node(root, &expanded, &context, &mut seen))
        .collect()
}

fn build_node<'a>(
    item: &'a Item,
    expanded: &[&'a Item],
    context: &HashSet<&str>,
    seen: &mut HashSet<&'a str>,
) -> Node<'a> {
    // A parent cycle must not recurse for ever.
    let fresh = seen.insert(item.id.as_str());
    let children = if fresh {
        expanded
            .iter()
            .filter(|c| c.parent.as_deref() == Some(item.id.as_str()))
            .map(|c| build_node(c, expanded, context, seen))
            .collect()
    } else {
        Vec::new()
    };
    Node {
        item,
        context: context.contains(item.id.as_str()),
        children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::item::{Assignee, Priority, Status, Validity};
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

    fn refs(items: &[Item]) -> Vec<&Item> {
        items.iter().collect()
    }

    fn ids(g: &Group) -> Vec<String> {
        g.items.iter().map(|i| i.id.clone()).collect()
    }

    fn by_value<'g, 'a>(groups: &'g [Group<'a>], value: &str) -> &'g Group<'a> {
        groups
            .iter()
            .find(|g| g.value.as_deref() == Some(value))
            .unwrap()
    }

    fn board(group_by: GroupBy) -> Board {
        Board {
            name: "t".into(),
            group_by,
            groups: Vec::new(),
            filter: FilterSpec::default(),
            direction: Direction::SideBySide,
            nesting: Nesting::Flat,
        }
    }

    #[test]
    fn groups_by_status_in_board_order() {
        let mut a = make("A");
        a.status = Status::Review;
        let b = make("B");
        let items = vec![a, b];
        let groups = group(&board(GroupBy::Status), &refs(&items), &items, &[]);
        let order: Vec<_> = groups.iter().map(|g| g.value.clone().unwrap()).collect();
        assert_eq!(
            order,
            ["new", "open", "in-progress", "review", "closed", "deferred"]
        );
        assert_eq!(ids(by_value(&groups, "new")), ["B"]);
        assert_eq!(ids(by_value(&groups, "review")), ["A"]);
        assert!(by_value(&groups, "open").items.is_empty());
    }

    #[test]
    fn groups_by_type() {
        let mut a = make("A");
        a.item_type = ItemType::Bug;
        let b = make("B");
        let items = vec![a, b];
        let groups = group(&board(GroupBy::Type), &refs(&items), &items, &[]);
        assert_eq!(ids(by_value(&groups, "bug")), ["A"]);
        assert_eq!(ids(by_value(&groups, "task")), ["B"]);
    }

    #[test]
    fn groups_by_priority_in_natural_order() {
        let mut a = make("A");
        a.priority = Priority::Extreme;
        let items = vec![a, make("B")];
        let groups = group(&board(GroupBy::Priority), &refs(&items), &items, &[]);
        let order: Vec<_> = groups.iter().map(|g| g.value.clone().unwrap()).collect();
        assert_eq!(order, ["low", "medium", "high", "critical", "extreme"]);
        assert_eq!(ids(by_value(&groups, "extreme")), ["A"]);
    }

    #[test]
    fn groups_by_assignee_and_unassigned_come_first() {
        let mut a = make("A");
        a.assignees = vec![Assignee {
            member: "ann@x.com".into(),
            capabilities: vec![],
        }];
        let b = make("B");
        let items = vec![a, b];
        let groups = group(&board(GroupBy::Assignee), &refs(&items), &items, &[]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].value, None);
        assert_eq!(ids(&groups[0]), ["B"]);
        assert_eq!(ids(by_value(&groups, "ann@x.com")), ["A"]);
    }

    #[test]
    fn a_decision_without_a_validity_is_proposed() {
        let mut a = make("A");
        a.item_type = ItemType::Decision;
        a.status = Status::Closed;
        a.validity = Some(Validity::Accepted);
        let mut b = make("B");
        b.item_type = ItemType::Decision;
        let items = vec![a, b];
        let groups = group(&Board::decisions(), &refs(&items), &items, &[]);
        assert!(groups.iter().all(|g| g.value.is_some()));
        assert_eq!(ids(by_value(&groups, "accepted")), ["A"]);
        assert_eq!(ids(by_value(&groups, "proposed")), ["B"]);
    }

    #[test]
    fn only_a_decision_has_proposed_by_default() {
        let mut d = make("D");
        d.item_type = ItemType::Decision;
        assert_eq!(d.effective_validity(), Some(Validity::Proposed));
        d.status = Status::Closed;
        d.validity = Some(Validity::Retired);
        assert_eq!(d.effective_validity(), Some(Validity::Retired));
        let t = make("T");
        assert_eq!(t.effective_validity(), None);
        // A task is no decision, so on a validity board it has no group
        // of its own and stands in the first.
        let items = vec![t];
        let mut by_validity = Board::decisions();
        by_validity.filter = FilterSpec::default();
        let groups = group(&by_validity, &refs(&items), &items, &[]);
        assert_eq!(groups[0].value, None);
        assert_eq!(ids(&groups[0]), ["T"]);
    }

    #[test]
    fn first_group_is_left_out_while_empty() {
        let mut tagged = make("A");
        tagged.tags = vec!["ui".into()];
        tagged.milestone = Some("M1".into());
        let items = vec![tagged];
        let known = vec!["M1".to_string()];
        let groups = group(&board(GroupBy::Milestone), &refs(&items), &items, &known);
        assert!(groups.iter().all(|g| g.value.is_some()));
        let groups = group(&board(GroupBy::Tag), &refs(&items), &items, &[]);
        assert!(groups.iter().all(|g| g.value.is_some()));
        let groups = group(&Board::kanban(), &refs(&items), &items, &[]);
        assert!(groups.iter().all(|g| g.value.is_some()));
    }

    #[test]
    fn items_with_no_shown_value_stand_in_the_first_group() {
        let mut a = make("A");
        a.priority = Priority::High;
        let b = make("B");
        let mut only_high = board(GroupBy::Priority);
        only_high.groups = vec!["high".into()];
        let items = vec![a, b];
        let groups = group(&only_high, &refs(&items), &items, &[]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].value, None);
        assert_eq!(ids(&groups[0]), ["B"]);
        assert_eq!(ids(&groups[1]), ["A"]);
    }

    #[test]
    fn values_set_the_order_of_the_groups() {
        let mut a = make("A");
        a.tags = vec!["x".into()];
        let mut b = make("B");
        b.tags = vec!["y".into()];
        let mut tags = board(GroupBy::Tag);
        tags.groups = vec!["y".into(), "x".into()];
        let items = vec![a, b];
        let groups = group(&tags, &refs(&items), &items, &[]);
        let order: Vec<_> = groups.iter().map(|g| g.value.clone().unwrap()).collect();
        assert_eq!(order, ["y", "x"]);
    }

    #[test]
    fn counts_split_open_and_closed() {
        let mut a = make("A");
        a.status = Status::Closed;
        let mut b = make("B");
        b.status = Status::Deferred;
        let c = make("C");
        let mut d = make("D");
        d.priority = Priority::Low;
        let items = vec![a, b, c, d];
        let groups = group(&board(GroupBy::Priority), &refs(&items), &items, &[]);
        let medium = by_value(&groups, "medium");
        assert_eq!((medium.open, medium.closed), (1, 2));
        let low = by_value(&groups, "low");
        assert_eq!((low.open, low.closed), (1, 0));
    }

    #[test]
    fn a_child_stands_with_its_parents_milestone() {
        let mut parent = make("P");
        parent.milestone = Some("M1".into());
        let mut child = make("C");
        child.parent = Some("P".into());
        let mut own = make("O");
        own.parent = Some("P".into());
        own.milestone = Some("M2".into());
        let items = vec![parent, child, own];
        let known = vec!["M1".to_string(), "M2".to_string()];
        let groups = group(&board(GroupBy::Milestone), &refs(&items), &items, &known);
        assert_eq!(ids(by_value(&groups, "M1")), ["P", "C"]);
        assert_eq!(ids(by_value(&groups, "M2")), ["O"]);
    }

    #[test]
    fn milestones_follow_project_order_then_unknown_ids() {
        let mut a = make("A");
        a.milestone = Some("Z-unknown".into());
        let mut b = make("B");
        b.milestone = Some("M2".into());
        let items = vec![a, b];
        let known = vec!["M1".to_string(), "M2".to_string()];
        let groups = group(&board(GroupBy::Milestone), &refs(&items), &items, &known);
        let order: Vec<_> = groups.iter().map(|g| g.value.clone().unwrap()).collect();
        assert_eq!(order, ["M1", "M2", "Z-unknown"]);
        assert!(by_value(&groups, "M1").items.is_empty());
    }

    #[test]
    fn an_item_with_several_tags_stands_in_every_group() {
        let mut a = make("A");
        a.tags = vec!["ui".into(), "api".into()];
        let mut b = make("B");
        b.tags = vec!["api".into()];
        let c = make("C");
        let items = vec![a, b, c];
        let groups = group(&board(GroupBy::Tag), &refs(&items), &items, &[]);
        assert_eq!(ids(&groups[0]), ["C"]);
        assert_eq!(ids(by_value(&groups, "api")), ["A", "B"]);
        assert_eq!(ids(by_value(&groups, "ui")), ["A"]);
    }

    #[test]
    fn fixed_boards_are_defined_in_code() {
        let kanban = Board::fixed("kanban").unwrap();
        assert_eq!(kanban.group_by, GroupBy::Status);
        assert_eq!(kanban.direction, Direction::SideBySide);

        let roadmap = Board::fixed("roadmap").unwrap();
        assert_eq!(roadmap.group_by, GroupBy::Milestone);
        assert_eq!(roadmap.direction, Direction::Below);
        assert_eq!(roadmap.nesting, Nesting::ByParent);

        let jobs = Board::fixed("jobs").unwrap();
        assert_eq!(jobs.group_by, GroupBy::Status);
        assert!(jobs.filter.jobs);

        let decisions = Board::fixed("decisions").unwrap();
        assert_eq!(decisions.group_by, GroupBy::Validity);
        assert_eq!(decisions.filter.item_type, vec![ItemType::Decision]);

        let ideas = Board::fixed("ideas").unwrap();
        assert_eq!(ideas.group_by, GroupBy::Status);
        assert_eq!(ideas.filter.item_type, vec![ItemType::Idea]);

        assert!(Board::fixed("nothing").is_none());
        assert_eq!(Board::fixed_boards().len(), RESERVED_NAMES.len());
    }

    #[test]
    fn fixed_names_are_reserved() {
        for name in RESERVED_NAMES {
            assert!(is_reserved(name));
            assert!(is_reserved(&name.to_uppercase()));
        }
        assert!(!is_reserved("mine"));
    }

    #[test]
    fn a_pinned_filter_holds_and_the_free_filter_narrows() {
        let mut a = make("A");
        a.item_type = ItemType::Decision;
        let mut b = make("B");
        b.item_type = ItemType::Decision;
        b.priority = Priority::High;
        let c = make("C");
        let items = vec![a, b, c];
        let decisions = Board::decisions();
        let nothing = FilterSpec {
            all: true,
            ..Default::default()
        };
        assert_eq!(decisions.select(&items, &nothing).len(), 2);
        let free = FilterSpec {
            priority: vec![Priority::High],
            all: true,
            ..Default::default()
        };
        let narrowed = decisions.select(&items, &free);
        assert_eq!(narrowed.len(), 1);
        assert_eq!(narrowed[0].id, "B");
        // A free type filter cannot widen the pin.
        let widen = FilterSpec {
            item_type: vec![ItemType::Task],
            all: true,
            ..Default::default()
        };
        assert!(decisions.select(&items, &widen).is_empty());
    }

    #[test]
    fn closed_decisions_stay_on_the_decisions_board() {
        let mut a = make("A");
        a.item_type = ItemType::Decision;
        a.status = Status::Closed;
        let items = vec![a];
        let free = FilterSpec {
            all: true,
            ..Default::default()
        };
        assert_eq!(Board::decisions().select(&items, &free).len(), 1);
    }

    #[test]
    fn nest_puts_children_under_parents_and_pulls_in_context() {
        let mut parent = make("P");
        parent.item_type = ItemType::Epic;
        let mut child = make("C");
        child.parent = Some("P".into());
        let mut grand = make("G");
        grand.parent = Some("C".into());
        let all = vec![parent, child, grand];
        // The group holds only the grandchild: P and C come as context.
        let group_items: Vec<&Item> = vec![&all[2]];
        let tree = nest(&group_items, &all);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].item.id, "P");
        assert!(tree[0].context);
        assert_eq!(tree[0].children[0].item.id, "C");
        assert!(tree[0].children[0].context);
        assert_eq!(tree[0].children[0].children[0].item.id, "G");
        assert!(!tree[0].children[0].children[0].context);
    }

    #[test]
    fn nest_survives_a_parent_cycle() {
        let mut a = make("A");
        a.parent = Some("B".into());
        let mut b = make("B");
        b.parent = Some("A".into());
        let all = vec![a, b];
        let group_items: Vec<&Item> = vec![&all[0]];
        // Must return, whatever it holds.
        let _ = nest(&group_items, &all);
    }

    #[test]
    fn group_by_parses_and_prints_its_names() {
        for g in GroupBy::ALL {
            assert_eq!(g.to_string().parse::<GroupBy>().unwrap(), *g);
        }
        assert!("colour".parse::<GroupBy>().is_err());
    }
}
