// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The boards as a host asks for them (JOY-02E7-1A, JOY-02E8-AC, ADR
//! JI-01AA-CE): the list with its numbers, a board with its groups formed
//! and named, and the writes `joy board add|edit|rm|share|unshare`. The
//! platform and the desktop app call these functions and put the answer on
//! their own wire, so a board is formed, counted, shared and refused in one
//! place and reads the same on every host. A host decides only what lies
//! below the interface: the zone and the clock it reads days in, the guard
//! gate it asks (and the refusal it turns into its own error), and how a
//! write is committed and synced afterwards.

use std::path::Path;

use chrono::{DateTime, TimeZone, Utc};

use crate::board::{self, Board, Direction, Group, GroupBy, Node};
use crate::event_log::{log_event_as, EventType};
use crate::filter::{FilterSpec, MemberFilter, Span};
use crate::guard::Action;
use crate::identity::Identity;
use crate::model::item::Item;
use crate::model::project::{MemberLayout, Project};
use crate::saved_board::{
    self as boards, BoardError, Entry, Found, NewBoard, SavedBoard, StoredFilter, Viewer,
};

/// What kind of refusal a board call ends in. A host turns it into its own
/// error type one to one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    /// Who may not: the guard or the board's membership.
    Guard,
    /// What is wrong with the input.
    Invalid,
    /// A board that is not there, or not shown to the caller.
    NotFound,
    /// The store could not be read or written.
    Store,
    /// An edit that asks for nothing to be changed: not a fault, a host
    /// says so in its own way (the CLI prints a line and exits well).
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    pub kind: OpKind,
    pub message: String,
}

pub type OpResult<T> = Result<T, OpError>;

fn invalid(message: impl Into<String>) -> OpError {
    OpError {
        kind: OpKind::Invalid,
        message: message.into(),
    }
}

fn store<E: std::fmt::Display>(e: E) -> OpError {
    OpError {
        kind: OpKind::Store,
        message: e.to_string(),
    }
}

/// A refusal of the board rules in [`crate::saved_board`]: who may not is a
/// guard refusal, what is wrong with the input is invalid input.
fn refused(e: BoardError) -> OpError {
    let kind = match e {
        BoardError::NotAMember | BoardError::NeedsManage => OpKind::Guard,
        _ => OpKind::Invalid,
    };
    OpError {
        kind,
        message: e.to_string(),
    }
}

/// The guard's answer for an action on a target: Ok to go on, an error to
/// stop. The host supplies it, as only it knows how the caller is named
/// and how a refusal is recorded.
pub type Gate<'a> = &'a dyn Fn(&Action, &str) -> OpResult<()>;

// ---------------------------------------------------------------------
// The caller
// ---------------------------------------------------------------------

/// The project and who is asking. `member` is the resolved at-rest key of
/// the caller, None for an account that is no member: it sees what is shown
/// to everyone, as `joy board ls` does for a caller joy cannot name.
pub fn caller(root: &Path, member: Option<&str>) -> OpResult<(Project, Viewer)> {
    let project = crate::store::load_project(root).map_err(store)?;
    let viewer = member.map(|m| Viewer::of(&project, m)).unwrap_or_default();
    Ok((project, viewer))
}

/// The IDs of the project's milestones in the order boards show them.
pub fn known_milestones(root: &Path) -> OpResult<Vec<String>> {
    Ok(
        crate::milestones::in_board_order(crate::milestones::load_milestones(root).map_err(store)?)
            .into_iter()
            .map(|m| m.id)
            .collect(),
    )
}

/// Whether the caller may change `saved`: a member of the board whom the
/// guard lets change boards (`guard_allows` is that answer for the create
/// capability, asked once per caller, never per board).
pub fn may_change(viewer: &Viewer, saved: &SavedBoard, guard_allows: bool) -> bool {
    saved.can_write(viewer) && guard_allows
}

/// A project whose members are still in project.yaml has no member IDs,
/// and a board belongs to member IDs: nothing is written until the project
/// has them (`joy update`).
pub fn needs_member_ids(project: &Project) -> OpResult<()> {
    if project.member_layout() == MemberLayout::InProject {
        return Err(invalid(format!(
            "{} Run joy update at a terminal.",
            crate::migrations::needs_an_update("Saved boards")
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Filters in words
// ---------------------------------------------------------------------

/// A filter as a host carries it: every part in the words of the CLI's
/// options. [`filter_spec`] reads it, [`FilterWords::of_stored`] writes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterWords {
    pub parent: Option<String>,
    pub item_type: Vec<String>,
    pub status: Vec<String>,
    pub priority: Vec<String>,
    /// As `--members` reads its tokens: member IDs, addresses and names of
    /// AI members, `me`, `none`/`unassigned`, and `*`.
    pub members: Vec<String>,
    pub milestone: Option<String>,
    pub tag: Option<String>,
    pub version: Option<String>,
    pub created: Option<String>,
    pub updated: Option<String>,
    pub from: Option<String>,
    pub until: Option<String>,
    pub blocked: bool,
    pub jobs: bool,
}

impl FilterWords {
    /// Whether the members say `me`: the caller must be named for it.
    pub fn wants_me(&self) -> bool {
        self.members
            .iter()
            .any(|t| t.trim().eq_ignore_ascii_case("me"))
    }

    /// What a stored filter says, in words.
    pub fn of_stored(filter: &StoredFilter) -> FilterWords {
        use crate::saved_board::{MembersKeyword, StoredMembers};
        FilterWords {
            parent: filter.parent.clone(),
            item_type: filter.item_type.iter().map(|t| t.to_string()).collect(),
            status: filter.status.iter().map(|t| t.to_string()).collect(),
            priority: filter.priority.iter().map(|t| t.to_string()).collect(),
            members: match &filter.assignee {
                None => Vec::new(),
                Some(StoredMembers::Named(ids)) => ids.clone(),
                Some(StoredMembers::Keyword(MembersKeyword::Unassigned)) => vec!["none".into()],
                Some(StoredMembers::Keyword(MembersKeyword::Assigned)) => vec!["*".into()],
            },
            milestone: filter.milestone.clone(),
            tag: filter.tag.clone(),
            version: filter.version.clone(),
            created: filter.created.as_ref().map(|s| s.to_string()),
            updated: filter.updated.as_ref().map(|s| s.to_string()),
            from: filter.from.as_ref().map(|s| s.to_string()),
            until: filter.until.as_ref().map(|s| s.to_string()),
            blocked: filter.blocked,
            jobs: filter.jobs,
        }
    }
}

fn member_key_for(project: &Project, given: &str) -> Option<String> {
    let given = given.trim();
    project
        .member_key(given)
        .or_else(|| project.member_key_for_email(given))
        .or_else(|| boards::member_key_of(project, given))
}

/// What `me` stands for, symmetrically across the (human, AI) delegation
/// pair: the caller, the human who delegated to the caller where the
/// caller is an AI member, and every AI member that human delegated to.
fn me_and_delegated(project: &Project, me: &str) -> Vec<String> {
    let mut keys = vec![me.to_string()];
    let human = project
        .members()
        .find(|(_, m)| m.delegation_to(me).is_some())
        .map(|(key, _)| key.clone())
        .unwrap_or_else(|| me.to_string());
    if !keys.contains(&human) {
        keys.push(human.clone());
    }
    if let Some(member) = project.member_by_key(&human) {
        for ai in member.ai_delegations.keys() {
            if !keys.contains(ai) {
                keys.push(ai.clone());
            }
        }
    }
    keys
}

/// The member part of a filter, as `--members` reads its tokens.
pub fn members_filter(
    tokens: &[String],
    project: &Project,
    caller_key: Option<&str>,
) -> OpResult<MemberFilter> {
    let mut wants_self = false;
    let mut unassigned = false;
    let mut any_assigned = false;
    let mut explicit: Vec<String> = Vec::new();
    for raw in tokens {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        match token.to_ascii_lowercase().as_str() {
            "me" => wants_self = true,
            "none" | "unassigned" => unassigned = true,
            "*" => any_assigned = true,
            _ => explicit.push(token.to_string()),
        }
    }
    if unassigned && any_assigned {
        return Err(invalid("--members 'none' and '*' are mutually exclusive"));
    }
    if (unassigned || any_assigned) && (wants_self || !explicit.is_empty()) {
        return Err(invalid(
            "--members 'none'/'unassigned' and '*' cannot be combined with member IDs or 'me'",
        ));
    }
    if unassigned {
        return Ok(MemberFilter::Unassigned);
    }
    if any_assigned {
        return Ok(MemberFilter::AnyAssigned);
    }
    let mut keys: Vec<String> = Vec::new();
    for given in &explicit {
        let key = member_key_for(project, given)
            .ok_or_else(|| invalid(format!("{given} is not a member of this project")))?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    if wants_self {
        let me = caller_key.ok_or_else(|| invalid("'me' needs a member of this project"))?;
        for key in me_and_delegated(project, me) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    Ok(if keys.is_empty() {
        MemberFilter::Any
    } else {
        MemberFilter::Specific(keys)
    })
}

fn span_of(text: &Option<String>) -> OpResult<Option<Span>> {
    text.as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.parse::<Span>().map_err(invalid))
        .transpose()
}

fn parse_all<T: std::str::FromStr<Err = String>>(values: &[String]) -> OpResult<Vec<T>> {
    values
        .iter()
        .map(|v| v.parse::<T>().map_err(invalid))
        .collect()
}

fn some_text(text: &Option<String>) -> Option<String> {
    text.as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// A filter in words as the shared filter. Like every board view it takes
/// closed and deferred items in (`all`): the groups decide what is shown.
pub fn filter_spec(
    words: &FilterWords,
    project: &Project,
    caller_key: Option<&str>,
) -> OpResult<FilterSpec> {
    if words.jobs {
        return Err(invalid(
            "jobs is pinned by the fixed board jobs only: a request cannot name it",
        ));
    }
    Ok(FilterSpec {
        parent: some_text(&words.parent),
        item_type: parse_all(&words.item_type)?,
        status: parse_all(&words.status)?,
        priority: parse_all(&words.priority)?,
        milestone: some_text(&words.milestone),
        tag: some_text(&words.tag),
        version: some_text(&words.version),
        members: members_filter(&words.members, project, caller_key)?,
        created: span_of(&words.created)?,
        updated: span_of(&words.updated)?,
        from: span_of(&words.from)?,
        until: span_of(&words.until)?,
        blocked: words.blocked,
        jobs: false,
        all: true,
    })
}

/// What a request pins, as the file holds it: members as member IDs.
pub fn stored_filter(
    words: &FilterWords,
    project: &Project,
    caller_key: Option<&str>,
) -> OpResult<StoredFilter> {
    StoredFilter::from_spec(&filter_spec(words, project, caller_key)?)
        .with_member_ids(project)
        .map_err(invalid)
}

// ---------------------------------------------------------------------
// Reading: the list and a shown board
// ---------------------------------------------------------------------

/// The items of `board` that pass its pinned filter and the free filter
/// `free`, with the days read in `tz` on the day of `now`.
fn visible<'a, Tz: TimeZone>(
    board: &Board,
    all_items: &'a [Item],
    free: &FilterSpec,
    tz: &Tz,
    now: DateTime<Utc>,
) -> Vec<&'a Item> {
    // The days of every span, pinned or free, are the days of the caller's
    // zone and `today` is the caller's today: never the machine's.
    let today = now.with_timezone(tz).date_naive();
    all_items
        .iter()
        .filter(|i| {
            crate::filter::matches_in(i, &board.filter, all_items, today, tz)
                && crate::filter::matches_in(i, free, all_items, today, tz)
        })
        .collect()
}

fn free_all() -> FilterSpec {
    FilterSpec {
        all: true,
        ..Default::default()
    }
}

/// How many people see a saved board: the project's people for a board shown
/// to everyone, the listed ones otherwise. An AI member is no one who sees
/// a board (a board is shared with people only).
pub fn people_who_see(project: &Project, board: &SavedBoard) -> u32 {
    if board.everyone {
        project
            .members()
            .filter(|(key, _)| !project.is_ai(key))
            .count() as u32
    } else {
        board
            .members
            .iter()
            .filter(|id| !boards::member_key_of(project, id).is_some_and(|key| project.is_ai(&key)))
            .count() as u32
    }
}

/// One line of the list of boards: the entry of [`boards::list`] and the
/// numbers the board draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub entry: Entry,
    /// How many people see it: the project's people for a board shown to
    /// everyone, the listed ones otherwise, 0 for a fixed board.
    pub members: u32,
    /// The caller may change the board.
    pub can_change: bool,
    /// How many groups the board draws, and how many items they hold, in
    /// the grouping and the filter of the board's own call.
    pub groups: u32,
    pub items: u32,
}

/// The boards `member` sees: the fixed boards first, then the saved ones
/// they read (`joy board ls`), each with its numbers.
pub fn list<Tz: TimeZone>(
    root: &Path,
    member: Option<&str>,
    guard_allows: bool,
    tz: &Tz,
    now: DateTime<Utc>,
) -> OpResult<Vec<Listed>> {
    let (project, viewer) = caller(root, member)?;
    let all = boards::load_all(root).map_err(store)?;
    let known_ms = known_milestones(root)?;
    let mut out = Vec::new();
    for entry in boards::list(&all, &viewer) {
        let saved = entry
            .id
            .as_ref()
            .and_then(|id| all.iter().find(|b| &b.id == id));
        let shown = match saved {
            Some(b) => b.to_board(&project),
            None => Board::fixed(&entry.name).unwrap_or_else(Board::kanban),
        };
        let items = board::load_items_for(root, &shown).map_err(store)?;
        let seen = visible(&shown, &items, &free_all(), tz, now);
        let groups = board::group(&shown, &seen, &items, &known_ms);
        out.push(Listed {
            members: saved.map(|b| people_who_see(&project, b)).unwrap_or(0),
            can_change: saved.is_some_and(|b| may_change(&viewer, b, guard_allows)),
            groups: groups.len() as u32,
            items: seen.len() as u32,
            entry,
        });
    }
    Ok(out)
}

fn what_you_see(all: &[SavedBoard], viewer: &Viewer) -> String {
    let mut out = String::from("Boards you can see:");
    for e in boards::list(all, viewer) {
        out.push_str(&format!(
            "\n  {}  {}",
            e.id.as_deref().unwrap_or(&e.name),
            e.name
        ));
    }
    out
}

/// The refusal for a name that is a fixed board, where a saved board is
/// needed: `what` is the verb (edited, removed, shared, pinned).
pub fn refuse_fixed(key: &str, what: &str) -> OpResult<()> {
    match Board::fixed(key) {
        Some(fixed) => Err(invalid(format!(
            "{} is a fixed board and cannot be {what}",
            fixed.name
        ))),
        None => Ok(()),
    }
}

/// The refusal for a name that fits several boards.
pub fn ambiguous(key: &str, several: &[&SavedBoard]) -> OpError {
    let mut out = format!("{key} fits several boards, give one ID:");
    for b in several {
        out.push_str(&format!("\n  {}  {}", b.id, b.name));
    }
    invalid(out)
}

/// The refusal for a board the caller does not see, with what they do.
pub fn unknown(key: &str, all: &[SavedBoard], viewer: &Viewer) -> OpError {
    OpError {
        kind: OpKind::NotFound,
        message: format!("unknown board: {key}\n{}", what_you_see(all, viewer)),
    }
}

/// The saved board `id` names among those the caller sees, for a call that
/// writes. A fixed board is refused with its words; a board the caller may
/// not read is not told apart from one that does not exist.
fn saved_by_id(all: &[SavedBoard], viewer: &Viewer, id: &str, what: &str) -> OpResult<SavedBoard> {
    refuse_fixed(id, what)?;
    match boards::find_by_id(all, viewer, id) {
        Found::Saved(b) => Ok(b.clone()),
        Found::Several(several) => Err(ambiguous(id, &several)),
        _ => Err(unknown(id, all, viewer)),
    }
}

/// What a board is: a fixed board's code or a saved board's file.
#[derive(Debug, Clone)]
pub enum Definition {
    Fixed(Board),
    Saved { board: SavedBoard, can_change: bool },
}

/// A node of a shown group's tree: an item by ID, `context` where it is
/// only there as an ancestor, with its children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownNode {
    pub id: String,
    pub context: bool,
    pub children: Vec<ShownNode>,
}

/// One group of a shown board, named for a person, with its open and
/// closed count and its items.
#[derive(Debug, Clone)]
pub struct ShownGroup {
    pub value: Option<String>,
    pub name: String,
    pub open: u32,
    pub closed: u32,
    pub items: Vec<Item>,
    /// The group's items nested under their parents, and
    /// the ancestors that stand there only as context.
    pub nodes: Vec<ShownNode>,
    pub context_items: Vec<Item>,
}

/// `joy board show`: a board and its groups, formed.
#[derive(Debug, Clone)]
pub struct Shown {
    pub definition: Definition,
    pub groups: Vec<ShownGroup>,
    /// Whether the board's groups list the closed and deferred items.
    pub lists_closed: bool,
}

/// How a person reads a group.
pub fn group_name(
    group_by: GroupBy,
    group: &Group,
    milestones: &[crate::model::Milestone],
) -> String {
    match group.value.as_deref() {
        None => match group_by {
            GroupBy::Assignee => "(unassigned)".to_string(),
            other => format!("(no {other})"),
        },
        Some(v) => match group_by {
            GroupBy::Milestone => milestones
                .iter()
                .find(|m| m.id == v)
                .map(|m| m.title.clone())
                .unwrap_or_else(|| v.to_string()),
            _ => v.to_string(),
        },
    }
}

fn node_of(node: &Node) -> ShownNode {
    ShownNode {
        id: node.item.id.clone(),
        context: node.context,
        children: node.children.iter().map(node_of).collect(),
    }
}

fn context_ids(nodes: &[Node], out: &mut Vec<String>) {
    for node in nodes {
        if node.context && !out.contains(&node.item.id) {
            out.push(node.item.id.clone());
        }
        context_ids(&node.children, out);
    }
}

/// One board with its groups (`joy board show`): a board ID or a name, the
/// caller's free filter on top of the pinned one.
pub fn show<Tz: TimeZone>(
    root: &Path,
    member: Option<&str>,
    guard_allows: bool,
    key: &str,
    free: Option<&FilterWords>,
    tz: &Tz,
    now: DateTime<Utc>,
) -> OpResult<Shown> {
    let (project, viewer) = caller(root, member)?;
    let all = boards::load_all(root).map_err(store)?;
    let (definition, shown) = match boards::find(&all, &viewer, key) {
        Found::Fixed(b) => (Definition::Fixed((*b).clone()), *b),
        Found::Saved(b) => (
            Definition::Saved {
                board: b.clone(),
                can_change: may_change(&viewer, b, guard_allows),
            },
            b.to_board(&project),
        ),
        Found::Several(several) => return Err(ambiguous(key, &several)),
        Found::Unknown => return Err(unknown(key, &all, &viewer)),
    };

    let free = match free {
        Some(words) => filter_spec(words, &project, member)?,
        None => free_all(),
    };
    let all_items = board::load_items_for(root, &shown).map_err(store)?;
    let seen = visible(&shown, &all_items, &free, tz, now);
    let milestone_list = if shown.group_by == GroupBy::Milestone {
        crate::milestones::in_board_order(crate::milestones::load_milestones(root).map_err(store)?)
    } else {
        Vec::new()
    };
    let known: Vec<String> = milestone_list.iter().map(|m| m.id.clone()).collect();
    let groups = board::group(&shown, &seen, &all_items, &known);

    let groups = groups
        .iter()
        .map(|g| {
            // The children of every item stand ready for every board: the
            // app opens a row in place, whatever the board stores.
            let nested = board::nest_family(&g.items, &all_items);
            let mut ids = Vec::new();
            context_ids(&nested, &mut ids);
            let context: Vec<Item> = all_items
                .iter()
                .filter(|i| ids.contains(&i.id))
                .cloned()
                .collect();
            let nodes: Vec<ShownNode> = nested.iter().map(node_of).collect();
            ShownGroup {
                value: g.value.clone(),
                name: group_name(shown.group_by, g, &milestone_list),
                open: g.open as u32,
                closed: g.closed as u32,
                items: g.items.iter().map(|i| (*i).clone()).collect(),
                nodes,
                context_items: context,
            }
        })
        .collect();
    Ok(Shown {
        definition,
        groups,
        lists_closed: shown.group_by.lists_closed(),
    })
}

/// Whether a board is drawn as the list: groups below each other.
pub fn is_list(board: &Board) -> bool {
    board.direction == Direction::Below
}

// ---------------------------------------------------------------------
// Writes
// ---------------------------------------------------------------------

fn parse_group(text: &str) -> OpResult<GroupBy> {
    text.parse::<GroupBy>().map_err(invalid)
}

/// The groups of a board as the file holds them: on an assignee board the
/// members as IDs.
fn stored_groups(group: GroupBy, given: &[String], project: &Project) -> OpResult<Vec<String>> {
    if group == GroupBy::Assignee {
        boards::ids_of(project, given).map_err(invalid)
    } else {
        Ok(given.to_vec())
    }
}

fn log(root: &Path, kind: EventType, id: &str, identity: &Identity) {
    log_event_as(root, kind, id, None, &identity.log_user());
}

/// `joy board add`. `groups` None starts the board with the groups joy
/// gives its attribute.
#[derive(Debug, Clone, Default)]
pub struct CreateBoard {
    pub name: String,
    pub group: String,
    pub groups: Option<Vec<String>>,
    pub pin: Option<FilterWords>,
    pub list: bool,
    pub everyone: bool,
    /// Who the board is listed with, as `joy board share` reads a member;
    /// people only. None: its creator alone.
    pub members: Option<Vec<String>>,
}

/// `joy board edit`: what is None stays as it is.
#[derive(Debug, Clone, Default)]
pub struct EditBoard {
    pub id: String,
    pub name: Option<String>,
    pub group: Option<String>,
    /// Replaces the list of groups; empty shows every value.
    pub groups: Option<Vec<String>>,
    pub add_groups: Vec<String>,
    pub rm_groups: Vec<String>,
    pub list: Option<bool>,
    pub everyone: Option<bool>,
    pub pin: Option<FilterWords>,
    pub unpin: Option<FilterWords>,
}

/// The member IDs a board is listed with: people only, as `joy board
/// share` reads them, each once and in the order given.
fn people_ids(project: &Project, given: &[String]) -> OpResult<Vec<String>> {
    let mut ids: Vec<String> = Vec::new();
    for member in given {
        let id = boards::member_id_of(project, member).map_err(invalid)?;
        let is_ai = boards::member_key_of(project, &id).is_some_and(|key| project.is_ai(&key));
        if is_ai {
            return Err(refused(BoardError::AiMember(member.trim().to_string())));
        }
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

pub fn create(
    root: &Path,
    identity: &Identity,
    gate: Gate,
    req: &CreateBoard,
) -> OpResult<SavedBoard> {
    let project = crate::store::load_project(root).map_err(store)?;
    needs_member_ids(&project)?;
    gate(&Action::ChangeBoard, "board")?;
    if req.everyone {
        gate(&Action::OpenBoardToAll, "board")?;
    }
    let member = identity.member.id();
    let viewer = Viewer::of(&project, member);
    let group = parse_group(&req.group)?;
    let groups = match &req.groups {
        Some(list) => list.clone(),
        None => {
            let items = crate::items::load_items(root).map_err(store)?;
            boards::starting_groups(group, member, &items, &|key| key.to_string())
        }
    };
    let new = NewBoard {
        name: req.name.clone(),
        group,
        groups: stored_groups(group, &groups, &project)?,
        filter: match &req.pin {
            Some(words) => stored_filter(words, &project, Some(member))?,
            None => StoredFilter::default(),
        },
        list: req.list,
        everyone: req.everyone,
        members: match &req.members {
            Some(given) => Some(people_ids(&project, given)?),
            None => None,
        },
    };
    let acronym = crate::store::load_acronym(root).map_err(store)?;
    let id = boards::next_id(root, &acronym, &req.name).map_err(store)?;
    let saved = SavedBoard::create(id.clone(), new, &viewer).map_err(refused)?;
    boards::check_milestones(&saved, &known_milestones(root)?).map_err(refused)?;
    boards::save(root, &saved).map_err(store)?;
    log(root, EventType::BoardCreated, &id, identity);
    Ok(saved)
}

pub fn edit(root: &Path, identity: &Identity, gate: Gate, req: &EditBoard) -> OpResult<SavedBoard> {
    let project = crate::store::load_project(root).map_err(store)?;
    needs_member_ids(&project)?;
    if req.groups.is_some() && (!req.add_groups.is_empty() || !req.rm_groups.is_empty()) {
        return Err(invalid(
            "groups replaces the list: it cannot come with add_groups or rm_groups",
        ));
    }
    if req.pin.is_some() && req.unpin.is_some() {
        return Err(invalid("a call pins or unpins, not both"));
    }
    let all = boards::load_all(root).map_err(store)?;
    let member = identity.member.id();
    let viewer = Viewer::of(&project, member);
    // A fixed board is refused before the guard speaks, as the CLI does.
    refuse_fixed(&req.id, "edited")?;
    gate(&Action::ChangeBoard, &req.id)?;
    if req.everyone.is_some() {
        gate(&Action::OpenBoardToAll, &req.id)?;
    }
    let mut saved = saved_by_id(&all, &viewer, &req.id, "edited")?;
    saved.ensure_writable(&viewer).map_err(refused)?;

    let mut changed = false;
    if let Some(name) = &req.name {
        saved.name = name.trim().to_string();
        changed = true;
    }
    if let Some(group) = &req.group {
        saved.group = parse_group(group)?;
        changed = true;
    }
    if let Some(given) = &req.groups {
        saved.groups = stored_groups(saved.group, given, &project)?;
        changed = true;
    }
    if !req.add_groups.is_empty() || !req.rm_groups.is_empty() {
        // A board with no listed groups shows every value: adding or
        // removing starts from that list.
        let known = known_milestones(root)?;
        let mut list = if saved.groups.is_empty() {
            let items = crate::items::load_items(root).map_err(store)?;
            let every = board::all_groups(saved.group, &items, &known);
            if saved.group == GroupBy::Assignee {
                // A member who left has no ID and no group of their own.
                every
                    .iter()
                    .filter_map(|key| boards::member_id_of(&project, key).ok())
                    .collect()
            } else {
                every
            }
        } else {
            saved.groups.clone()
        };
        for value in stored_groups(saved.group, &req.add_groups, &project)? {
            if !list.contains(&value) {
                list.push(value);
            }
        }
        for value in stored_groups(saved.group, &req.rm_groups, &project)? {
            if !list.contains(&value) {
                return Err(invalid(format!("{value} is not a group of this board")));
            }
            list.retain(|v| *v != value);
        }
        if list.is_empty() {
            return Err(invalid(
                "a board needs at least one group: use --groups none for every value",
            ));
        }
        saved.groups = list;
        changed = true;
    }
    if let Some(list) = req.list {
        saved.list = list;
        changed = true;
    }
    if let Some(everyone) = req.everyone {
        saved.set_everyone(everyone, &viewer).map_err(refused)?;
        changed = true;
    }
    if let Some(words) = &req.pin {
        let filter = stored_filter(words, &project, Some(member))?;
        if filter.is_empty() {
            return Err(invalid(
                "nothing to pin: name the filter options to write into the board",
            ));
        }
        saved.filter.pin(&filter);
        changed = true;
    }
    if let Some(words) = &req.unpin {
        let filter = stored_filter(words, &project, Some(member))?;
        if filter.is_empty() {
            let name_of = |id: &str| {
                boards::member_key_of(&project, id)
                    .map(|key| crate::member_ref::MemberRef::new(&key).display())
                    .unwrap_or_else(|| id.to_string())
            };
            let pinned = saved.filter.describe(&name_of);
            if pinned.is_empty() {
                return Err(invalid("nothing to unpin: the board pins nothing"));
            }
            return Err(invalid(format!(
                "nothing to unpin: name the filter options to take back (pinned: {pinned})"
            )));
        }
        saved.filter.unpin(&filter).map_err(invalid)?;
        changed = true;
    }
    if !changed {
        return Err(OpError {
            kind: OpKind::Unchanged,
            message: "nothing to change".into(),
        });
    }
    saved.validate().map_err(refused)?;
    boards::check_milestones(&saved, &known_milestones(root)?).map_err(refused)?;
    boards::update(root, &saved).map_err(store)?;
    log(root, EventType::BoardUpdated, &saved.id, identity);
    Ok(saved)
}

/// `joy board rm`: the ID of the board that is gone.
pub fn delete(root: &Path, identity: &Identity, gate: Gate, id: &str) -> OpResult<String> {
    Ok(delete_asking(root, identity, gate, id, &|_| true)?
        .map(|gone| gone.id)
        .unwrap_or_default())
}

/// [`delete`] for a host that asks the person first: `confirm` sees the
/// board once the caller is known to may remove it, and the board stays
/// where it is (None) if it says no.
pub fn delete_asking(
    root: &Path,
    identity: &Identity,
    gate: Gate,
    id: &str,
    confirm: &dyn Fn(&SavedBoard) -> bool,
) -> OpResult<Option<SavedBoard>> {
    let project = crate::store::load_project(root).map_err(store)?;
    needs_member_ids(&project)?;
    refuse_fixed(id, "removed")?;
    gate(&Action::ChangeBoard, id)?;
    let all = boards::load_all(root).map_err(store)?;
    let viewer = Viewer::of(&project, identity.member.id());
    let saved = saved_by_id(&all, &viewer, id, "removed")?;
    saved.ensure_writable(&viewer).map_err(refused)?;
    if !confirm(&saved) {
        return Ok(None);
    }
    boards::delete(root, &saved.id).map_err(store)?;
    log(root, EventType::BoardDeleted, &saved.id, identity);
    Ok(Some(saved))
}

/// What a change of a board's members came to.
#[derive(Debug, Clone)]
pub struct MembersChanged {
    pub board: SavedBoard,
    /// The ID the board's file holds for the member.
    pub member_id: String,
    /// False where the member was listed already: nothing was written.
    pub changed: bool,
}

/// `joy board share` (`add`) and `joy board unshare`: a member is listed or
/// taken off. Sharing with a member who is listed already changes nothing.
/// A board is shared with people only: an AI member is refused.
pub fn change_members(
    root: &Path,
    identity: &Identity,
    gate: Gate,
    id: &str,
    member: &str,
    add: bool,
) -> OpResult<MembersChanged> {
    let project = crate::store::load_project(root).map_err(store)?;
    needs_member_ids(&project)?;
    refuse_fixed(id, "shared")?;
    gate(&Action::ChangeBoard, id)?;
    let all = boards::load_all(root).map_err(store)?;
    let viewer = Viewer::of(&project, identity.member.id());
    let mut saved = saved_by_id(&all, &viewer, id, "shared")?;
    saved.ensure_writable(&viewer).map_err(refused)?;
    let member_id = boards::member_id_of(&project, member).map_err(invalid)?;
    if add {
        let is_ai =
            boards::member_key_of(&project, &member_id).is_some_and(|key| project.is_ai(&key));
        if is_ai {
            return Err(refused(BoardError::AiMember(member.trim().to_string())));
        }
        if !saved.share(&member_id, &viewer).map_err(refused)? {
            return Ok(MembersChanged {
                board: saved,
                member_id,
                changed: false,
            });
        }
    } else {
        saved.unshare(&member_id, &viewer).map_err(refused)?;
    }
    boards::update(root, &saved).map_err(store)?;
    log(root, EventType::BoardUpdated, &saved.id, identity);
    Ok(MembersChanged {
        board: saved,
        member_id,
        changed: true,
    })
}

// ---------------------------------------------------------------------
// The decision workflow's log lines
// ---------------------------------------------------------------------

/// Say what a decision's workflow changed besides what was asked: the
/// validity a status brought with it, or the status a validity brought.
/// One line each, the CLI's wording (`from -> to`).
pub fn log_followed<T: std::fmt::Display>(
    root: &Path,
    kind: EventType,
    item_id: &str,
    followed: Option<(T, T)>,
    by: &str,
) {
    if let Some((was, now)) = followed {
        log_event_as(root, kind, item_id, Some(&format!("{was} -> {now}")), by);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::item::{ItemType, Priority, Status, Validity};
    use std::path::PathBuf;

    const TROI: &str = "troi@example.com";
    const RIKER: &str = "riker@example.com";

    fn project(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jc-board-ops-{}-{}", tag, std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        crate::init::init(crate::init::InitOptions {
            root: dir.clone(),
            name: Some("Ops".into()),
            acronym: Some("OP".into()),
            user: Some(TROI.into()),
            language: None,
            ..Default::default()
        })
        .unwrap();
        let mut p = crate::store::load_project(&dir).unwrap();
        p.register_member(
            RIKER,
            crate::model::project::Member::person(crate::model::project::MemberCapabilities::All),
        )
        .unwrap();
        crate::store::save_project(&dir, &p).unwrap();
        dir
    }

    fn task(dir: &Path, n: u32, tags: &[&str], status: Status) -> Item {
        let mut item = Item::new(
            format!("OP-{n:04}-AA"),
            format!("Task {n}"),
            ItemType::Task,
            Priority::Medium,
            Vec::new(),
        );
        item.tags = tags.iter().map(|t| t.to_string()).collect();
        item.status = status;
        crate::items::save_item(dir, &item).unwrap();
        item
    }

    fn who(email: &str) -> Identity {
        Identity::new(email, None, true)
    }

    fn open(_: &Action, _: &str) -> OpResult<()> {
        Ok(())
    }

    fn new_board(name: &str, group: &str) -> CreateBoard {
        CreateBoard {
            name: name.into(),
            group: group.into(),
            ..Default::default()
        }
    }

    fn edit_of(id: &str) -> EditBoard {
        EditBoard {
            id: id.into(),
            ..Default::default()
        }
    }

    fn now() -> DateTime<Utc> {
        Utc::now()
    }

    #[test]
    fn a_line_of_the_list_carries_the_numbers_of_its_groups_items_and_people() {
        let dir = project("list");
        task(&dir, 1, &["ui"], Status::Open);
        task(&dir, 2, &["api"], Status::Open);
        let made = create(&dir, &who(TROI), &open, &new_board("By tag", "tag")).unwrap();
        let listed = list(&dir, Some(TROI), true, &Utc, now()).unwrap();
        let line = listed
            .iter()
            .find(|l| l.entry.id.as_deref() == Some(&made.id));
        let line = line.expect("the saved board is listed");
        assert_eq!((line.groups, line.items, line.members), (2, 2, 1));
        assert!(line.can_change);
        // the fixed boards are listed first and have no people
        assert!(listed[0].entry.id.is_none() && listed[0].members == 0);
        // a caller the guard does not let change boards may not change
        let listed = list(&dir, Some(TROI), false, &Utc, now()).unwrap();
        assert!(listed.iter().all(|l| !l.can_change));
    }

    fn with_ai(dir: &Path) {
        let mut p = crate::store::load_project(dir).unwrap();
        p.register_member(
            "claude",
            crate::model::project::Member::ai(
                crate::model::project::MemberCapabilities::all_for_ai(),
            ),
        )
        .unwrap();
        crate::store::save_project(dir, &p).unwrap();
    }

    #[test]
    fn a_board_is_not_shared_with_an_ai_member() {
        let dir = project("ai-share");
        with_ai(&dir);
        let made = create(&dir, &who(TROI), &open, &new_board("Mine", "status")).unwrap();
        let err = change_members(&dir, &who(TROI), &open, &made.id, "claude", true).unwrap_err();
        assert_eq!(err.kind, OpKind::Invalid);
        assert!(
            err.message.contains("shared with people only"),
            "{}",
            err.message
        );
        let after = boards::load_all(&dir).unwrap();
        assert_eq!(after[0].members.len(), 1, "nothing was written");
    }

    #[test]
    fn the_people_who_see_a_board_are_people_only() {
        let dir = project("ai-count");
        with_ai(&dir);
        let mut req = new_board("All", "status");
        req.everyone = true;
        create(&dir, &who(TROI), &open, &req).unwrap();
        let listed = list(&dir, Some(RIKER), true, &Utc, now()).unwrap();
        let line = listed.iter().find(|l| l.entry.name == "All").unwrap();
        assert_eq!(line.members, 2, "troi and riker, not the AI member");
    }

    #[test]
    fn a_board_by_assignee_still_groups_an_ai_member() {
        let dir = project("ai-group");
        with_ai(&dir);
        let mut item = task(&dir, 1, &[], Status::Open);
        item.assignees = vec![crate::model::item::Assignee {
            member: crate::member_ref::MemberRef::new("claude"),
            capabilities: Vec::new(),
        }];
        crate::items::update_item(&dir, &item).unwrap();
        let made = create(&dir, &who(TROI), &open, &new_board("Who", "assignee")).unwrap();
        let shown = show(&dir, Some(TROI), true, &made.id, None, &Utc, now()).unwrap();
        assert!(shown
            .groups
            .iter()
            .any(|g| g.value.as_deref() == Some("claude") && g.open == 1));
    }

    #[test]
    fn everyone_counts_every_member_of_the_project() {
        let dir = project("everyone");
        let mut req = new_board("All", "status");
        req.everyone = true;
        create(&dir, &who(TROI), &open, &req).unwrap();
        let listed = list(&dir, Some(RIKER), true, &Utc, now()).unwrap();
        let line = listed.iter().find(|l| l.entry.name == "All").unwrap();
        assert_eq!(line.members, 2);
        assert!(!line.can_change, "riker is not on the board's list");
    }

    #[test]
    fn a_shown_board_names_its_groups_counts_them_and_has_children_ready() {
        let dir = project("show");
        let parent = task(&dir, 1, &["ui"], Status::Open);
        let mut child = task(&dir, 2, &["api"], Status::Open);
        child.parent = Some(parent.id.clone());
        crate::items::save_item(&dir, &child).unwrap();
        let made = create(&dir, &who(TROI), &open, &new_board("By tag", "tag")).unwrap();
        let shown = show(&dir, Some(TROI), true, &made.id, None, &Utc, now()).unwrap();
        let api = shown
            .groups
            .iter()
            .find(|g| g.value.as_deref() == Some("api"))
            .unwrap();
        assert_eq!((api.open, api.closed, api.name.as_str()), (1, 0, "api"));
        // the child stands under its parent, who is there as context only
        assert_eq!(api.nodes.len(), 1);
        assert!(api.nodes[0].context && api.nodes[0].id == parent.id);
        assert_eq!(api.nodes[0].children[0].id, child.id);
        assert_eq!(api.context_items.len(), 1);
        // and a tile shows its children that stand in another group, as
        // context: the parent's group holds the child greyed
        let ui = shown
            .groups
            .iter()
            .find(|g| g.value.as_deref() == Some("ui"))
            .unwrap();
        assert_eq!(ui.nodes.len(), 1);
        assert!(!ui.nodes[0].context && ui.nodes[0].id == parent.id);
        assert_eq!(ui.nodes[0].children.len(), 1);
        assert!(
            ui.nodes[0].children[0].context,
            "the child is of the api group"
        );
        assert_eq!(ui.context_items[0].id, child.id);
        // a free filter narrows on top of the pinned one
        let free = FilterWords {
            tag: Some("ui".into()),
            ..Default::default()
        };
        let narrow = show(&dir, Some(TROI), true, &made.id, Some(&free), &Utc, now()).unwrap();
        let total: u32 = narrow.groups.iter().map(|g| g.open + g.closed).sum();
        assert_eq!(total, 1);
    }

    #[test]
    fn a_fixed_board_is_found_by_name_and_an_unknown_one_says_what_is_there() {
        let dir = project("fixed");
        let shown = show(&dir, Some(TROI), true, "decisions", None, &Utc, now()).unwrap();
        assert!(matches!(shown.definition, Definition::Fixed(_)));
        let err = show(&dir, Some(TROI), true, "nothing", None, &Utc, now()).unwrap_err();
        assert_eq!(err.kind, OpKind::NotFound);
        assert!(err.message.contains("Boards you can see:"));
    }

    #[test]
    fn creating_and_editing_refuse_in_the_words_of_the_cli() {
        let dir = project("refuse");
        let err = create(&dir, &who(TROI), &open, &new_board("kanban", "status")).unwrap_err();
        assert_eq!(err.kind, OpKind::Invalid);
        let err = create(&dir, &who(TROI), &open, &new_board("x", "colour")).unwrap_err();
        assert_eq!(err.kind, OpKind::Invalid);
        let err = edit(&dir, &who(TROI), &open, &edit_of("kanban")).unwrap_err();
        assert!(err.message.contains("fixed board and cannot be edited"));
        let made = create(&dir, &who(TROI), &open, &new_board("Mine", "status")).unwrap();
        let err = edit(&dir, &who(TROI), &open, &edit_of(&made.id)).unwrap_err();
        assert_eq!(err.message, "nothing to change");
        // a gate that says no stops the write
        let closed = |_: &Action, _: &str| -> OpResult<()> {
            Err(OpError {
                kind: OpKind::Guard,
                message: "no".into(),
            })
        };
        let err = edit(&dir, &who(TROI), &closed, &edit_of(&made.id)).unwrap_err();
        assert_eq!(err.kind, OpKind::Guard);
    }

    #[test]
    fn editing_changes_what_is_named_and_a_pin_comes_and_goes() {
        let dir = project("edit");
        let made = create(&dir, &who(TROI), &open, &new_board("Mine", "tag")).unwrap();
        let mut req = edit_of(&made.id);
        req.name = Some("Renamed".into());
        req.list = Some(true);
        req.pin = Some(FilterWords {
            priority: vec!["high".into()],
            ..Default::default()
        });
        let saved = edit(&dir, &who(TROI), &open, &req).unwrap();
        assert_eq!(saved.name, "Renamed");
        assert!(saved.list);
        assert_eq!(saved.filter.priority, vec![Priority::High]);
        let mut back = edit_of(&made.id);
        back.unpin = Some(FilterWords {
            priority: vec!["high".into()],
            ..Default::default()
        });
        let saved = edit(&dir, &who(TROI), &open, &back).unwrap();
        assert!(saved.filter.is_empty());
        let mut both = edit_of(&made.id);
        both.pin = Some(FilterWords::default());
        both.unpin = Some(FilterWords::default());
        assert!(edit(&dir, &who(TROI), &open, &both).is_err());
    }

    #[test]
    fn a_new_board_lists_the_members_it_is_made_with() {
        let dir = project("members");
        // none named: its creator alone
        let alone = create(&dir, &who(TROI), &open, &new_board("Alone", "status")).unwrap();
        assert_eq!(alone.members.len(), 1);
        // the list given is the list stored, each once, in the order given
        let mut req = new_board("Together", "status");
        req.members = Some(vec![TROI.into(), RIKER.into(), RIKER.into()]);
        let together = create(&dir, &who(TROI), &open, &req).unwrap();
        assert_eq!(together.members.len(), 2);
        assert_eq!(together.created_by, alone.created_by);
        let stored = boards::load_all(&dir).unwrap();
        assert_eq!(
            stored.iter().find(|b| b.id == together.id).unwrap().members,
            together.members
        );
        // people only: an AI member is refused, nothing is written
        let before = boards::load_all(&dir).unwrap().len();
        let mut ai = new_board("With AI", "status");
        ai.members = Some(vec![TROI.into(), "claude".into()]);
        assert!(create(&dir, &who(TROI), &open, &ai).is_err());
        // a board keeps at least one member
        let mut none = new_board("Nobody", "status");
        none.members = Some(vec![]);
        assert!(create(&dir, &who(TROI), &open, &none).is_err());
        assert_eq!(boards::load_all(&dir).unwrap().len(), before);
    }

    #[test]
    fn share_unshare_and_delete_keep_the_rules_and_log() {
        let dir = project("share");
        let made = create(&dir, &who(TROI), &open, &new_board("Mine", "status")).unwrap();
        let shared = change_members(&dir, &who(TROI), &open, &made.id, RIKER, true).unwrap();
        assert!(shared.changed);
        assert_eq!(shared.board.members.len(), 2);
        // a second share changes nothing
        let again = change_members(&dir, &who(TROI), &open, &made.id, RIKER, true).unwrap();
        assert!(!again.changed);
        assert_eq!(again.board.members.len(), 2);
        let left = change_members(&dir, &who(TROI), &open, &made.id, RIKER, false).unwrap();
        assert_eq!(left.board.members.len(), 1);
        // the last member cannot go
        let err = change_members(&dir, &who(TROI), &open, &made.id, TROI, false).unwrap_err();
        assert!(err.message.contains("last member"));
        let gone = delete(&dir, &who(TROI), &open, &made.id).unwrap();
        assert_eq!(gone, made.id);
        let err = delete(&dir, &who(TROI), &open, &made.id).unwrap_err();
        assert_eq!(err.kind, OpKind::NotFound);
    }

    #[test]
    fn a_filter_in_words_reads_the_members_like_the_cli() {
        let dir = project("words");
        let project = crate::store::load_project(&dir).unwrap();
        let spec = |members: &[&str]| {
            filter_spec(
                &FilterWords {
                    members: members.iter().map(|m| m.to_string()).collect(),
                    ..Default::default()
                },
                &project,
                Some(TROI),
            )
        };
        assert_eq!(spec(&["none"]).unwrap().members, MemberFilter::Unassigned);
        assert_eq!(spec(&["*"]).unwrap().members, MemberFilter::AnyAssigned);
        assert!(spec(&["none", "*"]).is_err());
        assert!(spec(&["none", RIKER])
            .unwrap_err()
            .message
            .contains("cannot be combined"));
        assert!(spec(&["*", "me"]).is_err());
        assert_eq!(spec(&[" ", ""]).unwrap().members, MemberFilter::Any);
        assert_eq!(spec(&["NONE"]).unwrap().members, MemberFilter::Unassigned);
        assert!(spec(&["nobody@example.com"]).is_err());
        assert_eq!(
            spec(&["me"]).unwrap().members,
            MemberFilter::Specific(vec![TROI.into()])
        );
        let jobs = FilterWords {
            jobs: true,
            ..Default::default()
        };
        assert!(filter_spec(&jobs, &project, None).is_err());
        // what a stored filter says comes back in the same words
        let stored = stored_filter(
            &FilterWords {
                members: vec!["none".into()],
                tag: Some("ui".into()),
                ..Default::default()
            },
            &project,
            None,
        )
        .unwrap();
        let words = FilterWords::of_stored(&stored);
        assert_eq!(words.members, vec!["none".to_string()]);
        assert_eq!(words.tag.as_deref(), Some("ui"));
    }

    #[test]
    fn me_stands_for_the_human_and_their_ai_members_whoever_asks() {
        let dir = project("me");
        with_ai(&dir);
        let mut p = crate::store::load_project(&dir).unwrap();
        p.member_by_key_mut(TROI).unwrap().put_delegation(
            "claude",
            crate::model::project::AiDelegationEntry {
                delegation_verifier: "v".into(),
                delegation_salt: Some("s".into()),
                created: Utc::now(),
                rotated: None,
                grant: None,
                model: None,
            },
        );
        crate::store::save_project(&dir, &p).unwrap();
        let mine = |who: &str| match members_filter(&["me".to_string()], &p, Some(who)).unwrap() {
            MemberFilter::Specific(mut keys) => {
                keys.sort();
                keys
            }
            other => panic!("{other:?}"),
        };
        let both = vec!["claude".to_string(), TROI.to_string()];
        assert_eq!(mine(TROI), both);
        assert_eq!(
            mine("claude"),
            both,
            "an AI session reads me as its human does"
        );
        assert_eq!(mine(RIKER), vec![RIKER.to_string()]);
    }

    #[test]
    fn a_followed_change_is_logged_as_one_line() {
        let dir = project("followed");
        let item = task(&dir, 1, &[], Status::Open);
        log_followed(
            &dir,
            EventType::ItemStatusChanged,
            &item.id,
            Some((Status::Open, Status::Closed)),
            TROI,
        );
        log_followed::<Validity>(&dir, EventType::ItemUpdated, &item.id, None, TROI);
        let log = std::fs::read_dir(dir.join(".joy/logs"))
            .unwrap()
            .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
            .collect::<String>();
        assert!(log.contains("open -> closed"), "{log}");
    }
}
