// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The saved boards (JOY-02E7-1A, JOY-02E8-AC, ADR JI-01AA-CE), as
//! [`crate::milestones`] is for the milestones: their files, and the
//! boards as a host asks for them: the list with its numbers, a board with
//! its groups formed and named, and the writes `joy board
//! add|edit|rm|share|unshare`. The platform and the desktop app call these
//! functions and put the answer on their own wire, so a board is formed,
//! counted, shared and refused in one place and reads the same on every
//! host. A host decides only what lies below the interface: the zone and
//! the clock it reads days in, the guard gate it asks (and the refusal it
//! turns into its own error), and how a write is committed and synced
//! afterwards. The board itself, as its file holds it, is
//! [`crate::model::saved_board`]; the grouping is [`crate::board`].

use std::path::Path;

use chrono::{DateTime, TimeZone, Utc};

use crate::board::{self, Board, Direction, Group, GroupBy, Node};
use crate::error::JoyError;
use crate::event_log::{log_event_as, EventType};
use crate::filter::{FilterSpec, MemberFilter, Span};
use crate::guard::Action;
use crate::identity::Identity;
use crate::model::item::Item;
use crate::model::project::{MemberLayout, Project};
use crate::model::saved_board::{
    board_filename, no_member_id, unknown_group, NewBoard, SavedBoard, StoredFilter, Viewer, Whose,
    KIND,
};
use crate::store;

/// How many groups a new board starts with where the attribute has too
/// many values to list them all: the assignees and tags in use.
pub const START_GROUPS: usize = 5;

/// The guard's answer for an action on a target: Ok to go on, an error to
/// stop. The host supplies it, as only it knows how the caller is named
/// and how a refusal is recorded.
pub type Gate<'a> = &'a dyn Fn(&Action, &str) -> Result<(), JoyError>;

// ---------------------------------------------------------------------
// The caller
// ---------------------------------------------------------------------

/// The project and who is asking. `member` is the resolved at-rest key of
/// the caller, None for an account that is no member: it sees what is shown
/// to everyone, as `joy board ls` does for a caller joy cannot name.
pub fn caller(root: &Path, member: Option<&str>) -> Result<(Project, Viewer), JoyError> {
    let project = crate::store::load_project(root)?;
    let viewer = member.map(|m| Viewer::of(&project, m)).unwrap_or_default();
    Ok((project, viewer))
}

/// The IDs of the project's milestones in the order boards show them.
pub fn known_milestones(root: &Path) -> Result<Vec<String>, JoyError> {
    Ok(
        crate::milestones::in_board_order(crate::milestones::load_milestones(root)?)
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
pub fn needs_member_ids(project: &Project) -> Result<(), JoyError> {
    if project.member_layout() == MemberLayout::InProject {
        return Err(JoyError::Other(crate::migrations::needs_an_update(
            "Saved boards",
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
        use crate::model::saved_board::{MembersKeyword, StoredMembers};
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
        .or_else(|| member_key_of(project, given))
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
) -> Result<MemberFilter, JoyError> {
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
        return Err(JoyError::Other(
            "--members 'none' and '*' are mutually exclusive".into(),
        ));
    }
    if (unassigned || any_assigned) && (wants_self || !explicit.is_empty()) {
        return Err(JoyError::Other(
            "--members 'none'/'unassigned' and '*' cannot be combined with member IDs or 'me'"
                .into(),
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
            .ok_or_else(|| JoyError::Other(format!("{given} is not a member of this project")))?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    if wants_self {
        let me = caller_key
            .ok_or_else(|| JoyError::Other("'me' needs a member of this project".into()))?;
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

fn span_of(text: &Option<String>) -> Result<Option<Span>, JoyError> {
    text.as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.parse::<Span>().map_err(JoyError::Other))
        .transpose()
}

/// A span of the item's own days, `--from` or `--until`: a point on each
/// side, never a duration alone, which only `--created` and `--updated`
/// read as the last days.
fn points_span_of(text: &Option<String>, option: &str) -> Result<Option<Span>, JoyError> {
    let span = span_of(text)?;
    if let Some(Span::Last(_)) = span {
        return Err(JoyError::Other(format!(
            "{option} takes a span FROM..TO such as -3d.. or ..+3d: a duration alone fits --created and --updated only"
        )));
    }
    Ok(span)
}

fn parse_all<T: std::str::FromStr<Err = String>>(values: &[String]) -> Result<Vec<T>, JoyError> {
    values
        .iter()
        .map(|v| v.parse::<T>().map_err(JoyError::Other))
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
) -> Result<FilterSpec, JoyError> {
    if words.jobs {
        return Err(JoyError::Other(
            "jobs is pinned by the fixed board jobs only: a request cannot name it".into(),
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
        from: points_span_of(&words.from, "--from")?,
        until: points_span_of(&words.until, "--until")?,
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
) -> Result<StoredFilter, JoyError> {
    StoredFilter::from_spec(&filter_spec(words, project, caller_key)?)
        .with_member_ids(project)
        .map_err(JoyError::Other)
}

// ---------------------------------------------------------------------
// Reading: the list and a shown board
// ---------------------------------------------------------------------

/// The items of `board` that pass its pinned filter and the free filter
/// `free`, with the days read in `tz` on the day of `now`.
fn visible_items<'a, Tz: TimeZone>(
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
            .filter(|id| !member_key_of(project, id).is_some_and(|key| project.is_ai(&key)))
            .count() as u32
    }
}

/// One line of the list of boards: the entry of [`list`] and the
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
) -> Result<Vec<Listed>, JoyError> {
    let (project, viewer) = caller(root, member)?;
    let all = load_boards(root)?;
    let known_ms = known_milestones(root)?;
    let mut out = Vec::new();
    for entry in list_entries(&all, &viewer) {
        let saved = entry
            .id
            .as_ref()
            .and_then(|id| all.iter().find(|b| &b.id == id));
        let shown = match saved {
            Some(b) => b.to_board(&project),
            None => Board::fixed(&entry.title).unwrap_or_else(Board::kanban),
        };
        let items = board::load_items_for(root, &shown)?;
        let seen = visible_items(&shown, &items, &free_all(), tz, now);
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

/// The refusal for a name that is a fixed board, where a saved board is
/// needed: `what` is the verb (edited, removed, shared, pinned).
pub fn refuse_fixed(key: &str, what: &str) -> Result<(), JoyError> {
    match Board::fixed(key) {
        Some(fixed) => Err(JoyError::Other(format!(
            "{} is a fixed board and cannot be {what}",
            fixed.name
        ))),
        None => Ok(()),
    }
}

/// The refusal for a name that fits several boards, as an ambiguous
/// item ID is refused.
pub fn ambiguous(several: &[&SavedBoard]) -> JoyError {
    let ids: Vec<&str> = several.iter().map(|b| b.id.as_str()).collect();
    JoyError::Other(format!("ambiguous board: {}", ids.join(", ")))
}

/// The saved board `id` names among those the caller sees, for a call that
/// writes. A fixed board is refused with its words; a board the caller may
/// not read is not told apart from one that does not exist.
fn saved_by_id(
    all: &[SavedBoard],
    viewer: &Viewer,
    id: &str,
    what: &str,
) -> Result<SavedBoard, JoyError> {
    refuse_fixed(id, what)?;
    match find_by_id(all, viewer, id) {
        Found::Saved(b) => Ok(b.clone()),
        Found::Several(several) => Err(ambiguous(&several)),
        _ => Err(JoyError::BoardNotFound(id.to_string())),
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
            // a member group names the member through the installed
            // resolver, never by its ref (ADR-042)
            GroupBy::Assignee => crate::member_ref::resolve_str(v),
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
) -> Result<Shown, JoyError> {
    let (project, viewer) = caller(root, member)?;
    let all = load_boards(root)?;
    let (definition, shown) = match find(&all, &viewer, key) {
        Found::Fixed(b) => (Definition::Fixed((*b).clone()), *b),
        Found::Saved(b) => (
            Definition::Saved {
                board: b.clone(),
                can_change: may_change(&viewer, b, guard_allows),
            },
            b.to_board(&project),
        ),
        Found::Several(several) => return Err(ambiguous(&several)),
        Found::Unknown => return Err(JoyError::BoardNotFound(key.to_string())),
    };

    let free = match free {
        Some(words) => filter_spec(words, &project, member)?,
        None => free_all(),
    };
    let all_items = board::load_items_for(root, &shown)?;
    let seen = visible_items(&shown, &all_items, &free, tz, now);
    let milestone_list = if shown.group_by == GroupBy::Milestone {
        crate::milestones::in_board_order(crate::milestones::load_milestones(root)?)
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

fn parse_group(text: &str) -> Result<GroupBy, JoyError> {
    text.parse::<GroupBy>().map_err(JoyError::Other)
}

/// The groups of a board as the file holds them: on an assignee board the
/// members as IDs.
fn stored_groups(
    group: GroupBy,
    given: &[String],
    project: &Project,
) -> Result<Vec<String>, JoyError> {
    if group == GroupBy::Assignee {
        ids_of(project, given).map_err(JoyError::Other)
    } else {
        Ok(given.to_vec())
    }
}

/// `joy board add`. `groups` None starts the board with the groups joy
/// gives its attribute.
#[derive(Debug, Clone, Default)]
pub struct CreateBoard {
    pub title: String,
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
    pub title: Option<String>,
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

/// The refusal for an AI member where a board is shared with people only.
fn ai_member(given: &str) -> JoyError {
    JoyError::Other(format!(
        "{} is an AI member: a board is shared with people only",
        given.trim()
    ))
}

/// The member IDs a board is listed with: people only, as `joy board
/// share` reads them, each once and in the order given.
fn people_ids(project: &Project, given: &[String]) -> Result<Vec<String>, JoyError> {
    let mut ids: Vec<String> = Vec::new();
    for member in given {
        let id = member_id_of(project, member).map_err(JoyError::Other)?;
        let is_ai = member_key_of(project, &id).is_some_and(|key| project.is_ai(&key));
        if is_ai {
            return Err(ai_member(member));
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
) -> Result<SavedBoard, JoyError> {
    let project = crate::store::load_project(root)?;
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
            let items = crate::items::load_items(root)?;
            starting_groups(group, member, &items, &|key| key.to_string())
        }
    };
    let new = NewBoard {
        title: req.title.clone(),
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
    let acronym = crate::store::load_acronym(root)?;
    let id = next_id(root, &acronym, &req.title)?;
    let saved = SavedBoard::create(id.clone(), new, &viewer)?;
    check_milestones(&saved, &known_milestones(root)?)?;
    save_board(root, &saved)?;
    log_event_as(
        root,
        EventType::BoardCreated,
        &id,
        None,
        &identity.log_user(),
    );
    Ok(saved)
}

pub fn edit(
    root: &Path,
    identity: &Identity,
    gate: Gate,
    req: &EditBoard,
) -> Result<SavedBoard, JoyError> {
    let project = crate::store::load_project(root)?;
    needs_member_ids(&project)?;
    if req.groups.is_some() && (!req.add_groups.is_empty() || !req.rm_groups.is_empty()) {
        return Err(JoyError::Other(
            "groups replaces the list: it cannot come with add_groups or rm_groups".into(),
        ));
    }
    if req.pin.is_some() && req.unpin.is_some() {
        return Err(JoyError::Other("a call pins or unpins, not both".into()));
    }
    let all = load_boards(root)?;
    let member = identity.member.id();
    let viewer = Viewer::of(&project, member);
    // A fixed board is refused before the guard speaks, as the CLI does.
    refuse_fixed(&req.id, "edited")?;
    gate(&Action::ChangeBoard, &req.id)?;
    if req.everyone.is_some() {
        gate(&Action::OpenBoardToAll, &req.id)?;
    }
    let mut saved = saved_by_id(&all, &viewer, &req.id, "edited")?;
    saved.ensure_writable(&viewer)?;

    let mut changed = false;
    if let Some(title) = &req.title {
        saved.title = title.trim().to_string();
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
            let items = crate::items::load_items(root)?;
            let every = board::all_groups(saved.group, &items, &known);
            if saved.group == GroupBy::Assignee {
                // A member who left has no ID and no group of their own.
                every
                    .iter()
                    .filter_map(|key| member_id_of(&project, key).ok())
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
                // a member group says the member, never its ref
                let shown = if saved.group == GroupBy::Assignee {
                    crate::member_ref::resolve_str(&value)
                } else {
                    value.clone()
                };
                return Err(JoyError::Other(format!(
                    "{shown} is not a group of this board"
                )));
            }
            list.retain(|v| *v != value);
        }
        if list.is_empty() {
            return Err(JoyError::Other(
                "a board needs at least one group: use --groups none for every value".into(),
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
        saved.set_everyone(everyone, &viewer)?;
        changed = true;
    }
    if let Some(words) = &req.pin {
        let filter = stored_filter(words, &project, Some(member))?;
        if filter.is_empty() {
            return Err(JoyError::Other(
                "nothing to pin: name the filter options to write into the board".into(),
            ));
        }
        saved.filter.pin(&filter);
        changed = true;
    }
    if let Some(words) = &req.unpin {
        let filter = stored_filter(words, &project, Some(member))?;
        if filter.is_empty() {
            let name_of = |id: &str| {
                member_key_of(&project, id)
                    .map(|key| crate::member_ref::MemberRef::new(&key).display())
                    .unwrap_or_else(|| id.to_string())
            };
            let pinned = saved.filter.describe(&name_of);
            if pinned.is_empty() {
                return Err(JoyError::Other(
                    "nothing to unpin: the board pins nothing".into(),
                ));
            }
            return Err(JoyError::Other(format!(
                "nothing to unpin: name the filter options to take back (pinned: {pinned})"
            )));
        }
        saved.filter.unpin(&filter).map_err(JoyError::Other)?;
        changed = true;
    }
    if !changed {
        return Err(JoyError::Other("nothing to change".into()));
    }
    saved.validate()?;
    check_milestones(&saved, &known_milestones(root)?)?;
    update_board(root, &saved)?;
    log_event_as(
        root,
        EventType::BoardUpdated,
        &saved.id,
        None,
        &identity.log_user(),
    );
    Ok(saved)
}

/// `joy board rm`: the ID of the board that is gone.
pub fn delete(root: &Path, identity: &Identity, gate: Gate, id: &str) -> Result<String, JoyError> {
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
) -> Result<Option<SavedBoard>, JoyError> {
    let project = crate::store::load_project(root)?;
    needs_member_ids(&project)?;
    refuse_fixed(id, "removed")?;
    gate(&Action::ChangeBoard, id)?;
    let all = load_boards(root)?;
    let viewer = Viewer::of(&project, identity.member.id());
    let saved = saved_by_id(&all, &viewer, id, "removed")?;
    saved.ensure_writable(&viewer)?;
    if !confirm(&saved) {
        return Ok(None);
    }
    delete_board(root, &saved.id)?;
    log_event_as(
        root,
        EventType::BoardDeleted,
        &saved.id,
        None,
        &identity.log_user(),
    );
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
) -> Result<MembersChanged, JoyError> {
    let project = crate::store::load_project(root)?;
    needs_member_ids(&project)?;
    refuse_fixed(id, "shared")?;
    gate(&Action::ChangeBoard, id)?;
    let all = load_boards(root)?;
    let viewer = Viewer::of(&project, identity.member.id());
    let mut saved = saved_by_id(&all, &viewer, id, "shared")?;
    saved.ensure_writable(&viewer)?;
    let member_id = member_id_of(&project, member).map_err(JoyError::Other)?;
    if add {
        let is_ai = member_key_of(&project, &member_id).is_some_and(|key| project.is_ai(&key));
        if is_ai {
            return Err(ai_member(member));
        }
        if !saved.share(&member_id, &viewer)? {
            return Ok(MembersChanged {
                board: saved,
                member_id,
                changed: false,
            });
        }
    } else {
        saved.unshare(&member_id, &viewer)?;
    }
    update_board(root, &saved)?;
    log_event_as(
        root,
        EventType::BoardUpdated,
        &saved.id,
        None,
        &identity.log_user(),
    );
    Ok(MembersChanged {
        board: saved,
        member_id,
        changed: true,
    })
}

// ---------------------------------------------------------------------
// Lookups and files
// ---------------------------------------------------------------------

/// The groups a new board starts with when it is given an attribute and
/// no groups. Status, type, priority, validity and milestone start with
/// every value, stored as an empty list so new values and milestones
/// appear by themselves. An assignee board starts with the caller, then
/// the other members assigned to at least one item, by name; a tag board
/// with the first tags in use, alphabetically; both up to
/// [`START_GROUPS`] groups, stored as a list. `name_of` gives the name a
/// member key is sorted by.
pub fn starting_groups(
    group_by: GroupBy,
    caller: &str,
    items: &[crate::model::item::Item],
    name_of: &dyn Fn(&str) -> String,
) -> Vec<String> {
    match group_by {
        GroupBy::Assignee => {
            let mut others: Vec<String> = Vec::new();
            for item in items {
                for key in board::values_of(GroupBy::Assignee, item, items) {
                    if key != caller && !others.contains(&key) {
                        others.push(key);
                    }
                }
            }
            others.sort_by_key(|key| (name_of(key), key.clone()));
            let mut out: Vec<String> = Vec::new();
            if !caller.trim().is_empty() {
                out.push(caller.to_string());
            }
            out.extend(others);
            out.truncate(START_GROUPS);
            out
        }
        GroupBy::Tag => {
            let mut tags = board::all_groups(GroupBy::Tag, items, &[]);
            tags.truncate(START_GROUPS);
            tags
        }
        GroupBy::Status
        | GroupBy::Type
        | GroupBy::Priority
        | GroupBy::Validity
        | GroupBy::Milestone => Vec::new(),
    }
}

/// Refuse a milestone group that is no milestone of the project,
/// naming the ones that can be added. Other attributes are not checked
/// here: [`SavedBoard::validate`] holds the fixed lists, and a tag or an
/// assignee no item has yet is allowed.
pub fn check_milestones(board: &SavedBoard, known: &[String]) -> Result<(), JoyError> {
    if board.group != GroupBy::Milestone {
        return Ok(());
    }
    for value in &board.groups {
        if !known.contains(value) {
            let allowed = if known.is_empty() {
                "the project has no milestones".to_string()
            } else {
                known.join(", ")
            };
            return Err(unknown_group(GroupBy::Milestone, value, &allowed));
        }
    }
    Ok(())
}

/// One line of the list of boards the caller sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// None for a fixed board: it has no ID.
    pub id: Option<String>,
    /// A saved board's title; a fixed board's name.
    pub title: String,
    pub group: GroupBy,
    pub whose: Whose,
}

/// The boards `by` sees: the fixed boards (they have no ID: by name), then
/// the saved boards that are read by them, in the order of their files like
/// every other list.
pub fn list_entries(boards: &[SavedBoard], by: &Viewer) -> Vec<Entry> {
    let mut fixed = Board::fixed_boards();
    fixed.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out: Vec<Entry> = fixed
        .into_iter()
        .map(|b| Entry {
            id: None,
            title: b.name,
            group: b.group_by,
            whose: Whose::Fixed,
        })
        .collect();
    out.extend(visible(boards, by).into_iter().map(|b| Entry {
        id: Some(b.id.clone()),
        title: b.title.clone(),
        group: b.group,
        whose: b.whose(),
    }));
    out
}

/// The saved boards `by` may read.
pub fn visible<'a>(boards: &'a [SavedBoard], by: &Viewer) -> Vec<&'a SavedBoard> {
    boards.iter().filter(|b| b.can_read(by)).collect()
}

/// What a reference to a board (an ID or a name) stands for.
#[derive(Debug)]
pub enum Found<'a> {
    Fixed(Box<Board>),
    Saved(&'a SavedBoard),
    /// A name that fits several boards the caller sees.
    Several(Vec<&'a SavedBoard>),
    /// Nothing the caller sees.
    Unknown,
}

/// Find the board `key` names among the fixed boards and those `by`
/// reads: a fixed board by its reserved name, a saved board by its ID
/// (the short form without the two hash characters too), else by title.
/// A board the caller may not read is not found, so it is not told apart
/// from one that does not exist.
pub fn find<'a>(boards: &'a [SavedBoard], by: &Viewer, key: &str) -> Found<'a> {
    if let Some(fixed) = Board::fixed(key) {
        return Found::Fixed(Box::new(fixed));
    }
    let seen = visible(boards, by);
    match by_id(&seen, key) {
        IdMatch::One(b) => return Found::Saved(b),
        IdMatch::Several(list) => return Found::Several(list),
        IdMatch::None => {}
    }
    let named: Vec<&SavedBoard> = seen
        .into_iter()
        .filter(|b| b.title.eq_ignore_ascii_case(key))
        .collect();
    match named.len() {
        0 => Found::Unknown,
        1 => Found::Saved(named[0]),
        _ => Found::Several(named),
    }
}

/// Find the board `id` names among those `by` reads, by ID only. A
/// fixed board is not a saved board and is not found here.
pub fn find_by_id<'a>(boards: &'a [SavedBoard], by: &Viewer, id: &str) -> Found<'a> {
    match by_id(&visible(boards, by), id) {
        IdMatch::One(b) => Found::Saved(b),
        IdMatch::Several(list) => Found::Several(list),
        IdMatch::None => Found::Unknown,
    }
}

enum IdMatch<'a> {
    One(&'a SavedBoard),
    Several(Vec<&'a SavedBoard>),
    None,
}

fn by_id<'a>(seen: &[&'a SavedBoard], key: &str) -> IdMatch<'a> {
    if let Some(b) = seen.iter().find(|b| b.id.eq_ignore_ascii_case(key)) {
        return IdMatch::One(b);
    }
    let short = format!("{}-", key.to_uppercase());
    let hits: Vec<&SavedBoard> = seen
        .iter()
        .copied()
        .filter(|b| b.id.to_uppercase().starts_with(&short))
        .collect();
    match hits.len() {
        0 => IdMatch::None,
        1 => IdMatch::One(hits[0]),
        _ => IdMatch::Several(hits),
    }
}

/// The member ID of the project member `given` names: an address, the
/// name of an AI member, or a member ID itself.
pub fn member_id_of(project: &Project, given: &str) -> Result<String, String> {
    let given = given.trim();
    let key = project
        .member_key(given)
        .or_else(|| project.member_key_for_email(given))
        .or_else(|| {
            project
                .members()
                .find(|(_, m)| m.file_id.as_deref() == Some(given))
                .map(|(key, _)| key.clone())
        });
    let Some(key) = key else {
        return Err(format!("{given} is not a member of this project"));
    };
    project
        .member_by_key(&key)
        .and_then(|m| m.file_id.clone())
        .ok_or_else(|| no_member_id().to_string())
}

/// The member IDs of the members `given` names (addresses, AI member
/// names or member IDs), in order. A board file holds IDs only.
pub fn ids_of(project: &Project, given: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for g in given {
        let id = member_id_of(project, g)?;
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

/// The keys the items carry for the member IDs `ids`. An ID the project
/// no longer knows (a member who left) stays as it is and matches
/// nothing.
pub fn keys_of_ids(project: &Project, ids: &[String]) -> Vec<String> {
    ids.iter()
        .map(|id| member_key_of(project, id).unwrap_or_else(|| id.clone()))
        .collect()
}

/// The at-rest key of the member with this member ID, if the project
/// still has them.
pub fn member_key_of(project: &Project, member_id: &str) -> Option<String> {
    project
        .members()
        .find(|(_, m)| m.file_id.as_deref() == Some(member_id))
        .map(|(key, _)| key.clone())
}

// ---------------------------------------------------------------------
// The files
// ---------------------------------------------------------------------

fn boards_dir(root: &Path) -> std::path::PathBuf {
    store::joy_dir(root).join(store::BOARDS_DIR)
}

fn rel_path(filename: &str) -> String {
    format!("{}/{}/{}", store::JOY_DIR, store::BOARDS_DIR, filename)
}

/// Load every saved board, in the order of their files (the order of
/// their IDs). Not filtered by who may read them: use [`visible`].
pub fn load_boards(root: &Path) -> Result<Vec<SavedBoard>, JoyError> {
    let dir = boards_dir(root);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|e| JoyError::ReadFile {
            path: dir.clone(),
            source: e,
        })?
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.path()
                .extension()
                .is_some_and(|ext| ext == "yaml" || ext == "yml")
        })
        .collect();
    entries.sort_by_key(|e| e.file_name());
    entries
        .into_iter()
        .map(|e| read_board_file(&e.path()))
        .collect()
}

/// Read one board file: YAML, then the board schema migrations
/// (`migrations::board_yaml`), then the strict typed model, as
/// `items::read_item_file` reads an item.
fn read_board_file(path: &Path) -> Result<SavedBoard, JoyError> {
    let bytes = std::fs::read(path).map_err(|e| JoyError::ReadFile {
        path: path.to_path_buf(),
        source: e,
    })?;
    let value: serde_yaml_ng::Value = store::yaml_from_bytes(path, bytes)?;
    let (value, _migrated) = crate::migrations::board_yaml::apply(value);
    serde_yaml_ng::from_value(value).map_err(|e| JoyError::YamlParse {
        path: path.to_path_buf(),
        source: e,
    })
}

/// Write a board to its file and stage it.
pub fn save_board(root: &Path, board: &SavedBoard) -> Result<(), JoyError> {
    let dir = boards_dir(root);
    std::fs::create_dir_all(&dir).map_err(|e| JoyError::CreateDir {
        path: dir.clone(),
        source: e,
    })?;
    let filename = board_filename(&board.id, &board.title);
    store::write_yaml(&dir.join(&filename), board)?;
    crate::git_ops::auto_git_add(root, &[&rel_path(&filename)]);
    Ok(())
}

/// Write a changed board in place. The file follows the name: when the
/// name changed, the old file goes.
pub fn update_board(root: &Path, board: &SavedBoard) -> Result<(), JoyError> {
    let old = find_board_file(root, &board.id)?;
    save_board(root, board)?;
    let new = boards_dir(root).join(board_filename(&board.id, &board.title));
    if old != new {
        let old_name = old
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let _ = std::fs::remove_file(&old);
        crate::git_ops::auto_git_add(root, &[&rel_path(&old_name)]);
    }
    Ok(())
}

/// Delete the file of the board `id`.
pub fn delete_board(root: &Path, id: &str) -> Result<(), JoyError> {
    let path = find_board_file(root, id)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    std::fs::remove_file(&path).map_err(|e| JoyError::WriteFile { path, source: e })?;
    crate::git_ops::auto_git_add(root, &[&rel_path(&name)]);
    Ok(())
}

pub fn find_board_file(root: &Path, id: &str) -> Result<std::path::PathBuf, JoyError> {
    let dir = boards_dir(root);
    let prefix = format!("{id}-");
    let entries = std::fs::read_dir(&dir).map_err(|e| JoyError::ReadFile {
        path: dir.clone(),
        source: e,
    })?;
    for entry in entries.filter_map(|e| e.ok()) {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            return Ok(entry.path());
        }
    }
    Err(JoyError::BoardNotFound(id.to_string()))
}

/// The next board ID by scanning the existing files: acronym, kind
/// letters, a counter of two hex digits and two hash characters of the
/// name, as milestone IDs are built.
pub fn next_id(root: &Path, acronym: &str, title: &str) -> Result<String, JoyError> {
    let prefix = format!("{acronym}-{KIND}-");
    let suffix = crate::items::title_hash_suffix(title);
    let dir = boards_dir(root);
    let mut max_num: u8 = 0;
    if dir.is_dir() {
        let entries = std::fs::read_dir(&dir).map_err(|e| JoyError::ReadFile {
            path: dir.clone(),
            source: e,
        })?;
        for entry in entries.filter_map(|e| e.ok()) {
            let file = entry.file_name();
            let file = file.to_string_lossy();
            if let Some(hex) = file.strip_prefix(&prefix).and_then(|rest| rest.get(..2)) {
                if let Ok(num) = u8::from_str_radix(hex, 16) {
                    max_num = max_num.max(num);
                }
            }
        }
    }
    let next = max_num
        .checked_add(1)
        .ok_or_else(|| JoyError::Other(format!("{prefix} ID space exhausted (max {prefix}FF)")))?;
    Ok(format!("{prefix}{next:02X}-{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::item::{ItemType, Priority, Status};
    use std::path::PathBuf;

    const TROI: &str = "troi@example.com";
    const RIKER: &str = "riker@example.com";

    #[test]
    fn an_assignee_group_names_the_member_never_the_ref() {
        crate::member_ref::install(crate::member_ref::MemberResolver::anonymous(None));
        let group = Group {
            value: Some("m-7f3a9c".into()),
            items: Vec::new(),
            open: 0,
            closed: 0,
        };
        let name = group_name(GroupBy::Assignee, &group, &[]);
        crate::member_ref::uninstall();
        assert_eq!(name, crate::member_ref::AUTH_REQUIRED);
    }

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

    fn open(_: &Action, _: &str) -> Result<(), JoyError> {
        Ok(())
    }

    fn new_board(name: &str, group: &str) -> CreateBoard {
        CreateBoard {
            title: name.into(),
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
        assert!(matches!(err, JoyError::Other(_)));
        assert!(err.to_string().contains("shared with people only"), "{err}");
        let after = load_boards(&dir).unwrap();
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
        let line = listed.iter().find(|l| l.entry.title == "All").unwrap();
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
        let line = listed.iter().find(|l| l.entry.title == "All").unwrap();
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
    fn a_fixed_board_is_found_by_name_and_an_unknown_one_is_not_found() {
        let dir = project("fixed");
        let shown = show(&dir, Some(TROI), true, "decisions", None, &Utc, now()).unwrap();
        assert!(matches!(shown.definition, Definition::Fixed(_)));
        let err = show(&dir, Some(TROI), true, "nothing", None, &Utc, now()).unwrap_err();
        assert_eq!(err.to_string(), "board not found: nothing");
    }

    #[test]
    fn creating_and_editing_refuse_in_the_words_of_the_cli() {
        let dir = project("refuse");
        let err = create(&dir, &who(TROI), &open, &new_board("kanban", "status")).unwrap_err();
        assert!(matches!(err, JoyError::Other(_)));
        let err = create(&dir, &who(TROI), &open, &new_board("x", "colour")).unwrap_err();
        assert!(matches!(err, JoyError::Other(_)));
        let err = edit(&dir, &who(TROI), &open, &edit_of("kanban")).unwrap_err();
        assert!(err.to_string().contains("fixed board and cannot be edited"));
        let made = create(&dir, &who(TROI), &open, &new_board("Mine", "status")).unwrap();
        let err = edit(&dir, &who(TROI), &open, &edit_of(&made.id)).unwrap_err();
        assert_eq!(err.to_string(), "nothing to change");
        // a gate that says no stops the write
        let closed = |_: &Action, _: &str| -> Result<(), JoyError> {
            Err(JoyError::GuardDenied("no".into()))
        };
        let err = edit(&dir, &who(TROI), &closed, &edit_of(&made.id)).unwrap_err();
        assert!(matches!(err, JoyError::GuardDenied(_)));
    }

    #[test]
    fn editing_changes_what_is_named_and_a_pin_comes_and_goes() {
        let dir = project("edit");
        let made = create(&dir, &who(TROI), &open, &new_board("Mine", "tag")).unwrap();
        let mut req = edit_of(&made.id);
        req.title = Some("Renamed".into());
        req.list = Some(true);
        req.pin = Some(FilterWords {
            priority: vec!["high".into()],
            ..Default::default()
        });
        let saved = edit(&dir, &who(TROI), &open, &req).unwrap();
        assert_eq!(saved.title, "Renamed");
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
        let stored = load_boards(&dir).unwrap();
        assert_eq!(
            stored.iter().find(|b| b.id == together.id).unwrap().members,
            together.members
        );
        // people only: an AI member is refused, nothing is written
        let before = load_boards(&dir).unwrap().len();
        let mut ai = new_board("With AI", "status");
        ai.members = Some(vec![TROI.into(), "claude".into()]);
        assert!(create(&dir, &who(TROI), &open, &ai).is_err());
        // a board keeps at least one member
        let mut none = new_board("Nobody", "status");
        none.members = Some(vec![]);
        assert!(create(&dir, &who(TROI), &open, &none).is_err());
        assert_eq!(load_boards(&dir).unwrap().len(), before);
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
        assert!(err.to_string().contains("last member"));
        let gone = delete(&dir, &who(TROI), &open, &made.id).unwrap();
        assert_eq!(gone, made.id);
        let err = delete(&dir, &who(TROI), &open, &made.id).unwrap_err();
        assert!(matches!(err, JoyError::BoardNotFound(_)));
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
            .to_string()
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
}
