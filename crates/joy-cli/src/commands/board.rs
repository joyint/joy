// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `joy board` (JOY-02E7-1A, JOY-02E8-AC, ADR JI-01AA-CE): the kanban
//! when no command is given, `joy board add|ls|show|edit|rm|share|unshare`
//! for the saved boards, shaped like `joy milestone`, and the drawing of a
//! board. What a board is, what a person may read and write, and the
//! grouping come from joy-core ([`joy_core::boards`], [`joy_core::board`]);
//! this file asks, says and lays the groups out, side by side or below
//! each other.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use anyhow::{bail, Result};
use clap::{Args, Subcommand};

use joy_core::board::{self, Board, Direction, Group, GroupBy, Nesting, Node};
use joy_core::boards::{self, Found};
use joy_core::context::Context;
use joy_core::error::JoyError;
use joy_core::event_log;
use joy_core::guard::Action;
use joy_core::identity::Identity;
use joy_core::member_ref::MemberRef;
use joy_core::milestones;
use joy_core::model::item::{Item, Status, Validity};
use joy_core::model::project::Project;
use joy_core::model::saved_board::{SavedBoard, Viewer, Whose};
use joy_core::store;

use crate::color;
use crate::commands::ai as ai_cmd;
use crate::commands::filter_args::FilterArgs;
use crate::commands::init::{self as init_cmd, InitArgs};
use crate::prompt;
use crate::BoardOptions;

#[derive(Args)]
pub(crate) struct BoardArgs {
    #[command(subcommand)]
    pub command: Option<BoardCommand>,

    #[command(flatten)]
    pub options: BoardOptions,
}

#[derive(Subcommand)]
pub(crate) enum BoardCommand {
    /// Create a saved board
    Add(AddArgs),
    /// List boards
    Ls,
    /// Show a board
    Show(ShowArgs),
    /// Modify a saved board
    Edit(EditArgs),
    /// Delete a saved board
    Rm(RmArgs),
    /// Add a member to a saved board
    Share(ShareArgs),
    /// Remove a member from a saved board
    Unshare(ShareArgs),
}

const GROUPS: [&str; 7] = [
    "status",
    "type",
    "priority",
    "assignee",
    "milestone",
    "tag",
    "validity",
];

#[derive(Args)]
pub struct AddArgs {
    /// Board name
    name: String,

    /// Group by: status|type|priority|assignee|milestone|tag|validity
    #[arg(long, value_parser = GROUPS, hide_possible_values = true)]
    group: String,

    /// Groups shown, in order (CSV, "none" for every value)
    #[arg(long, value_delimiter = ',')]
    groups: Vec<String>,

    /// Show the groups side by side (the default)
    #[arg(long, conflicts_with = "list")]
    tiles: bool,

    /// Show the groups below each other
    #[arg(long)]
    list: bool,

    /// Show the board to everyone
    #[arg(long)]
    everyone: bool,

    #[command(flatten)]
    filter: FilterArgs,
}

#[derive(Args)]
pub(crate) struct ShowArgs {
    /// Board ID or name (fixed boards: kanban, roadmap, jobs, decisions, ideas)
    pub board: String,

    #[command(flatten)]
    pub options: BoardOptions,
}

#[derive(Args)]
pub struct EditArgs {
    /// Board ID (or the name of a fixed board to list its groups)
    id: String,

    /// New name
    #[arg(short, long)]
    name: Option<String>,

    /// New group by: status|type|priority|assignee|milestone|tag|validity
    #[arg(long, value_parser = GROUPS, hide_possible_values = true)]
    group: Option<String>,

    /// List the groups, or replace them (CSV, "none" for every value)
    #[arg(long, num_args = 0..=1, value_delimiter = ',', conflicts_with_all = ["add_group", "rm_group"])]
    groups: Option<Vec<String>>,

    /// Add one group, keeping the rest (repeatable)
    #[arg(long = "add-group", value_name = "GROUP")]
    add_group: Vec<String>,

    /// Remove one group, keeping the rest (repeatable)
    #[arg(long = "rm-group", value_name = "GROUP")]
    rm_group: Vec<String>,

    /// Show the groups side by side
    #[arg(long, conflicts_with = "list")]
    tiles: bool,

    /// Show the groups below each other
    #[arg(long)]
    list: bool,

    /// Show the board to everyone
    #[arg(long, conflicts_with = "no_everyone")]
    everyone: bool,

    /// Show the board to its members only
    #[arg(long)]
    no_everyone: bool,

    /// Write the filter options into the board
    #[arg(long, conflicts_with = "unpin")]
    pin: bool,

    /// Remove the filter options from the board
    #[arg(long)]
    unpin: bool,

    #[command(flatten)]
    filter: FilterArgs,
}

#[derive(Args)]
pub struct RmArgs {
    /// Board ID
    id: String,

    /// Skip confirmation
    #[arg(long)]
    force: bool,
}

#[derive(Args)]
pub struct ShareArgs {
    /// Board ID
    id: String,

    /// Member (email)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_member))]
    member: String,
}

pub fn run(args: BoardArgs) -> Result<()> {
    match args.command {
        None => kanban(&args.options),
        Some(BoardCommand::Add(a)) => run_add(a),
        Some(BoardCommand::Ls) => run_ls(),
        Some(BoardCommand::Show(a)) => run_show(a),
        Some(BoardCommand::Edit(a)) => run_edit(a),
        Some(BoardCommand::Rm(a)) => run_rm(a),
        Some(BoardCommand::Share(a)) => run_share(a),
        Some(BoardCommand::Unshare(a)) => run_unshare(a),
    }
}

/// The project root, from where the command runs.
fn root() -> Result<std::path::PathBuf> {
    let cwd = std::env::current_dir()?;
    store::find_project_root(&cwd).ok_or_else(|| JoyError::NotInitialized.into())
}

/// Who is asking, for a command that only reads: a caller joy cannot
/// name sees what is shown to everyone.
fn viewer_of(root: &std::path::Path) -> Viewer {
    let Ok(project) = store::load_project(root) else {
        return Viewer::default();
    };
    match joy_core::identity::resolve_identity(root) {
        Ok(identity) => Viewer::of(&project, identity.member.id()),
        Err(_) => Viewer::default(),
    }
}

/// A project whose members are still in project.yaml has no member IDs,
/// and a board belongs to member IDs: the project is updated first, the
/// way every command that needs the update asks for it.
fn needs_member_ids(root: &std::path::Path) -> Result<()> {
    let project = store::load_project(root)?;
    if boards::needs_member_ids(&project).is_err() {
        crate::migrations::needed_for(root, "Saved boards")?;
    }
    Ok(())
}

/// A write of joy-core's board calls, with this command's guard gate: the
/// authentication the guard asks for and its refusal as the CLI reports it
/// stay here, everything a board is and refuses lives in joy-core.
fn write<T>(
    ctx: &mut Context,
    call: impl FnOnce(&std::path::Path, &Identity, boards::Gate) -> Result<T, JoyError>,
) -> Result<T> {
    let root = ctx.root.clone();
    let identity = ctx.identity.clone();
    let refused: RefCell<Option<anyhow::Error>> = RefCell::new(None);
    let ctx = RefCell::new(ctx);
    let gate = |action: &Action, target: &str| -> Result<(), JoyError> {
        crate::auth_gate::enforce(&mut ctx.borrow_mut(), action, target).map_err(|e| {
            let message = e.to_string();
            *refused.borrow_mut() = Some(e);
            JoyError::GuardDenied(message)
        })
    };
    match call(&root, &identity, &gate) {
        Ok(done) => Ok(done),
        Err(e) => Err(refused.into_inner().unwrap_or_else(|| e.into())),
    }
}

/// The name of the groups option's "none" as joy-core takes it: the empty
/// list shows every value.
fn groups_given(given: &[String]) -> Vec<String> {
    if given == ["none"] {
        Vec::new()
    } else {
        given.to_vec()
    }
}

fn run_add(args: AddArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;
    needs_member_ids(&ctx.root)?;

    let saved = write(&mut ctx, |root, identity, gate| {
        boards::create(
            root,
            identity,
            gate,
            &boards::CreateBoard {
                name: args.name.clone(),
                group: args.group.clone(),
                groups: (!args.groups.is_empty()).then(|| groups_given(&args.groups)),
                pin: Some(args.filter.words()),
                list: args.list,
                everyone: args.everyone,
                members: None,
            },
        )
    })?;

    let log_user = ctx.log_user();
    if crate::output::is_json() {
        crate::output::emit(&saved)?;
    } else {
        println!("Created {} {}", color::id(&saved.id), saved.name);
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("board add {} {}", saved.id, saved.name),
        &log_user,
    );
    Ok(())
}

fn run_ls() -> Result<()> {
    let root = root()?;
    let all = boards::load_boards(&root)?;
    let viewer = viewer_of(&root);
    let entries = boards::list_entries(&all, &viewer);

    if crate::output::is_json() {
        let list: Vec<BoardListEntry> = entries
            .iter()
            .map(|e| BoardListEntry {
                id: e.id.clone(),
                name: e.name.clone(),
                group: e.group.to_string(),
                whose: match e.whose {
                    Whose::Fixed => "fixed",
                    Whose::Everyone => "everyone",
                    Whose::Own => "own",
                    Whose::Shared(_) => "shared",
                },
                members: all
                    .iter()
                    .find(|b| Some(&b.id) == e.id.as_ref())
                    .map(|b| b.members.len()),
            })
            .collect();
        return crate::output::emit(BoardListPayload {
            total: list.len(),
            boards: list,
        });
    }

    if entries.is_empty() {
        println!("No boards.");
        return Ok(());
    }

    let w = color::terminal_width();
    println!("{}", color::header("Boards"));

    for e in &entries {
        // A fixed board has no ID: it stands by its name alone.
        let lead = match &e.id {
            Some(id) => format!("{} {}", color::id(id), e.name),
            None => e.name.clone(),
        };
        println!(
            "  {}{} [{}]",
            lead,
            color::label(&format!(" ({})", e.group)),
            e.whose
        );
    }

    println!("{}", color::label(&"-".repeat(w)));
    println!("{}", color::label(&color::plural(entries.len(), "board")));

    Ok(())
}

fn run_show(args: ShowArgs) -> Result<()> {
    let root = root()?;
    let all = boards::load_boards(&root)?;
    let viewer = viewer_of(&root);

    match boards::find(&all, &viewer, &args.board) {
        Found::Fixed(b) => show_board(*b, &args.options, false, None),
        Found::Saved(b) => {
            let project = store::load_project(&root)?;
            show_board(b.to_board(&project), &args.options, false, Some(&b.id))?;
            if crate::output::is_json() {
                return Ok(());
            }
            // when and by whom, as `joy show` says it for an item
            let date = color::label(&b.created.format("%Y-%m-%d %H:%M").to_string());
            match b.created_by.as_deref() {
                Some(id) => println!(
                    "{} {} by {}",
                    color::label("Created:"),
                    date,
                    color::user(&who(&project, id))
                ),
                None => println!("{} {}", color::label("Created:"), date),
            }
            Ok(())
        }
        Found::Several(several) => Err(boards::ambiguous(&several).into()),
        Found::Unknown => Err(JoyError::BoardNotFound(args.board.clone()).into()),
    }
}

fn run_edit(args: EditArgs) -> Result<()> {
    if args.groups.as_ref().is_some_and(|g| g.is_empty()) {
        return ls_groups(&args);
    }
    boards::refuse_fixed(&args.id, "edited")?;
    let mut ctx = crate::crypt_session::load_context()?;
    needs_member_ids(&ctx.root)?;
    if !args.pin && !args.unpin && !FilterArgs::is_empty(&args.filter) {
        bail!("filter options are written into the board with --pin and taken back with --unpin");
    }

    let asked = args.name.is_some()
        || args.group.is_some()
        || args.groups.is_some()
        || !args.add_group.is_empty()
        || !args.rm_group.is_empty()
        || args.tiles
        || args.list
        || args.everyone
        || args.no_everyone
        || args.pin
        || args.unpin;
    if !asked {
        let all = boards::load_boards(&ctx.root)?;
        let saved = match boards::find_by_id(&all, &viewer_of(&ctx.root), &args.id) {
            Found::Saved(b) => b.clone(),
            Found::Several(several) => return Err(boards::ambiguous(&several).into()),
            _ => return Err(JoyError::BoardNotFound(args.id.clone()).into()),
        };
        if crate::output::is_json() {
            return crate::output::emit(&saved);
        }
        println!(
            "Nothing to change. Use flags like --name, --group, --groups, --add-group, --list."
        );
        return Ok(());
    }

    let saved = write(&mut ctx, |root, identity, gate| {
        boards::edit(
            root,
            identity,
            gate,
            &boards::EditBoard {
                id: args.id.clone(),
                name: args.name.clone(),
                group: args.group.clone(),
                groups: args.groups.as_deref().map(groups_given),
                add_groups: args.add_group.clone(),
                rm_groups: args.rm_group.clone(),
                list: (args.tiles || args.list).then_some(args.list),
                everyone: (args.everyone || args.no_everyone).then_some(args.everyone),
                pin: args.pin.then(|| args.filter.words()),
                unpin: args.unpin.then(|| args.filter.words()),
            },
        )
    })?;

    let log_user = ctx.log_user();
    if crate::output::is_json() {
        crate::output::emit(&saved)?;
    } else {
        println!("Updated {} {}", color::id(&saved.id), saved.name);
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("board edit {} {}", saved.id, saved.name),
        &log_user,
    );
    Ok(())
}

/// `joy board edit <board> --groups` with no value: the one thing `edit`
/// does on a fixed board. Reads only, so any board the caller sees will
/// do, and nothing else may be asked for in the same call.
fn ls_groups(args: &EditArgs) -> Result<()> {
    let root = root()?;
    let changes = args.name.is_some()
        || args.group.is_some()
        || !args.add_group.is_empty()
        || !args.rm_group.is_empty()
        || args.tiles
        || args.list
        || args.everyone
        || args.no_everyone
        || args.pin
        || args.unpin
        || !FilterArgs::is_empty(&args.filter);
    if changes {
        bail!("listing the groups changes nothing: give --groups alone");
    }
    let all = boards::load_boards(&root)?;
    let viewer = viewer_of(&root);
    match boards::find(&all, &viewer, &args.id) {
        Found::Fixed(b) => list_groups(&b, None),
        Found::Saved(b) => {
            let project = store::load_project(&root)?;
            list_groups(&b.to_board(&project), Some(&b.id))
        }
        Found::Several(several) => Err(boards::ambiguous(&several).into()),
        Found::Unknown => Err(JoyError::BoardNotFound(args.id.clone()).into()),
    }
}

fn run_rm(args: RmArgs) -> Result<()> {
    boards::refuse_fixed(&args.id, "removed")?;
    let mut ctx = crate::crypt_session::load_context()?;
    needs_member_ids(&ctx.root)?;

    let ask = |saved: &SavedBoard| {
        if args.force {
            return true;
        }
        eprint!(
            "Delete board {} {}? (y/N): ",
            color::id(&saved.id),
            saved.name
        );
        let mut input = String::new();
        let _ = std::io::stdin().read_line(&mut input);
        input.trim().eq_ignore_ascii_case("y")
    };
    let gone = write(&mut ctx, |root, identity, gate| {
        boards::delete_asking(root, identity, gate, &args.id, &ask)
    })?;
    let Some(saved) = gone else {
        println!("Cancelled.");
        return Ok(());
    };

    let log_user = ctx.log_user();
    if crate::output::is_json() {
        crate::output::emit(&saved)?;
    } else {
        println!("Deleted {} {}", color::id(&saved.id), saved.name);
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("board rm {} {}", saved.id, saved.name),
        &log_user,
    );
    Ok(())
}

fn run_share(args: ShareArgs) -> Result<()> {
    boards::refuse_fixed(&args.id, "shared")?;
    change_members(args, true)
}

fn run_unshare(args: ShareArgs) -> Result<()> {
    boards::refuse_fixed(&args.id, "shared")?;
    change_members(args, false)
}

/// The member as a person reads them: address or name, never the ID.
fn who(project: &Project, member_id: &str) -> String {
    match boards::member_key_of(project, member_id) {
        Some(key) => MemberRef::new(&key).display(),
        None => member_id.to_string(),
    }
}

fn change_members(args: ShareArgs, add: bool) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;
    needs_member_ids(&ctx.root)?;

    let done = write(&mut ctx, |root, identity, gate| {
        boards::change_members(root, identity, gate, &args.id, &args.member, add)
    })?;
    let saved = done.board;
    let name = who(&store::load_project(&ctx.root)?, &done.member_id);

    if !done.changed {
        if crate::output::is_json() {
            return crate::output::emit(&saved);
        }
        println!("{} is already a member of {}.", name, color::id(&saved.id));
        return Ok(());
    }

    let log_user = ctx.log_user();
    if crate::output::is_json() {
        crate::output::emit(&saved)?;
    } else if add {
        println!("Shared {} with {}", color::id(&saved.id), name);
    } else {
        println!("Removed {} from {}", name, color::id(&saved.id));
    }

    let verb = if add { "share" } else { "unshare" };
    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("board {verb} {} {}", saved.id, saved.name),
        &log_user,
    );
    Ok(())
}

const MIN_COL_WIDTH: usize = 12;
const COL_GAP: usize = 1;

/// The kanban: what `joy`, `joy board` and `joy kanban` show. Outside a
/// project it offers to start one.
pub fn kanban(options: &BoardOptions) -> Result<()> {
    show_board(Board::kanban(), options, true, None)
}

/// `joy roadmap`.
pub fn roadmap(options: &BoardOptions) -> Result<()> {
    show_board(Board::roadmap(), options, false, None)
}

/// Draw `board`. `id` is the ID of a saved board, None for a fixed one.
pub(crate) fn show_board(
    mut board: Board,
    options: &BoardOptions,
    welcome_outside: bool,
    id: Option<&str>,
) -> Result<()> {
    // Children under their parents is a way of showing, of this call only.
    if options.tree {
        board.nesting = Nesting::ByParent;
    }
    let cwd = std::env::current_dir()?;

    let root = match store::find_project_root(&cwd) {
        Some(r) => r,
        None if welcome_outside => {
            welcome_and_maybe_init(&cwd)?;
            return Ok(());
        }
        None => return Err(joy_core::error::JoyError::NotInitialized.into()),
    };

    // Encrypted items decrypt transparently once their zone keys are in.
    crate::crypt_session::ensure_zone_keys()?;

    let all_items = board::load_items_for(&root, &board)?;

    // A board always takes closed and deferred items in (the groups and
    // the roadmap's counts need them); what is shown of them is decided
    // below, so the filter's default-hide rule is switched off.
    let free = options.filter.to_spec(&root, true)?;
    let visible: Vec<&Item> = board.select(&all_items, &free);

    let milestone_list = if board.group_by == GroupBy::Milestone {
        milestones::in_board_order(milestones::load_milestones(&root)?)
    } else {
        Vec::new()
    };
    let known: Vec<String> = milestone_list.iter().map(|m| m.id.clone()).collect();
    let groups = board::group(&board, &visible, &all_items, &known);

    if crate::output::is_json() {
        return crate::output::emit(BoardPayload {
            id: id.map(str::to_string),
            board: board.name.clone(),
            group: board.group_by.to_string(),
            groups: groups
                .iter()
                .map(|g| GroupPayload {
                    value: g.value.clone(),
                    count: g.items.len(),
                    open: g.open,
                    closed: g.closed,
                    items: g.items.iter().map(|i| (*i).clone()).collect(),
                })
                .collect(),
        });
    }

    let look = Look::new(&board, &milestone_list);
    // Closed and deferred items are listed by boards whose groups say
    // so; the others hide them unless asked (--all or a status filter).
    let hide_inactive =
        !board.group_by.lists_closed() && !(options.all || !options.filter.status.is_empty());
    let project = store::load_project(&root).ok();
    let project_name = project
        .as_ref()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "(unnamed)".to_string());

    match board.direction {
        Direction::SideBySide => {
            if groups.iter().all(|g| g.items.is_empty()) {
                println!("{}", look.empty_message());
                return Ok(());
            }
            // The size the board header names: what the board pins, before
            // anything is filtered on top of it.
            let pinned = board
                .select(
                    &all_items,
                    &joy_core::filter::FilterSpec {
                        all: true,
                        ..Default::default()
                    },
                )
                .len();
            render_columns(
                &board,
                &groups,
                &all_items,
                &look,
                options,
                &root,
                &project_name,
                project.as_ref(),
                pinned,
            );
        }
        Direction::Below => render_sections(
            &board,
            &groups,
            &all_items,
            &look,
            options,
            hide_inactive,
            &project_name,
        ),
    }
    Ok(())
}

/// List the groups of `board` in their order, each with its open and
/// closed count, and change nothing (`joy board edit <board> --groups`).
pub(crate) fn list_groups(board: &Board, id: Option<&str>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;
    crate::crypt_session::ensure_zone_keys()?;
    let all_items = board::load_items_for(&root, board)?;
    let visible: Vec<&Item> = board.select(
        &all_items,
        &joy_core::filter::FilterSpec {
            all: true,
            ..Default::default()
        },
    );
    let milestone_list = if board.group_by == GroupBy::Milestone {
        milestones::in_board_order(milestones::load_milestones(&root)?)
    } else {
        Vec::new()
    };
    let known: Vec<String> = milestone_list.iter().map(|m| m.id.clone()).collect();
    let groups = board::group(board, &visible, &all_items, &known);
    let look = Look::new(board, &milestone_list);

    if crate::output::is_json() {
        return crate::output::emit(GroupListPayload {
            id: id.map(str::to_string),
            board: board.name.clone(),
            group: board.group_by.to_string(),
            groups: groups
                .iter()
                .map(|g| GroupCount {
                    value: g.value.clone(),
                    name: look.name(g),
                    open: g.open,
                    closed: g.closed,
                })
                .collect(),
        });
    }
    for g in &groups {
        println!("{}  {} open, {} closed", look.name(g), g.open, g.closed);
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct GroupListPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    board: String,
    group: String,
    groups: Vec<GroupCount>,
}

#[derive(serde::Serialize)]
struct GroupCount {
    value: Option<String>,
    name: String,
    open: usize,
    closed: usize,
}

/// Words and marks of a board's groups: how a group is named and what
/// stands in front of it.
struct Look<'a> {
    group_by: GroupBy,
    noun: &'static str,
    milestones: HashMap<&'a str, &'a joy_core::model::Milestone>,
}

impl<'a> Look<'a> {
    fn new(board: &Board, milestone_list: &'a [joy_core::model::Milestone]) -> Self {
        let noun = if board.filter.jobs {
            "job"
        } else if board.filter.item_type == [joy_core::model::item::ItemType::Decision] {
            "decision"
        } else if board.filter.item_type == [joy_core::model::item::ItemType::Idea] {
            "idea"
        } else {
            "item"
        };
        Look {
            group_by: board.group_by,
            noun,
            milestones: milestone_list.iter().map(|m| (m.id.as_str(), m)).collect(),
        }
    }

    fn empty_message(&self) -> String {
        match self.noun {
            "job" => "No jobs. Run `joy add job \"Title\" <SCOPE>` to create one.".to_string(),
            "decision" => "No decisions. Run `joy add decision \"...\"` to create one.".to_string(),
            "idea" => "No ideas. Run `joy add idea \"...\"` to create one.".to_string(),
            _ => "No items. Run `joy add` to create one.".to_string(),
        }
    }

    /// The name of a group as a person reads it.
    fn name(&self, group: &Group) -> String {
        match group.value.as_deref() {
            None => match self.group_by {
                GroupBy::Assignee => "(unassigned)".to_string(),
                other => format!("(no {other})"),
            },
            Some(v) => match self.group_by {
                GroupBy::Status | GroupBy::Type | GroupBy::Priority | GroupBy::Validity => {
                    v.to_uppercase()
                }
                GroupBy::Assignee => MemberRef::new(v).display(),
                GroupBy::Milestone => match self.milestones.get(v) {
                    Some(ms) => ms.title.clone(),
                    None => v.to_string(),
                },
                GroupBy::Tag => v.to_string(),
            },
        }
    }

    /// The mark in front of a column heading, empty when there is none.
    fn indicator(&self, group: &Group) -> String {
        match (self.group_by, group.value.as_deref()) {
            (GroupBy::Status, Some(v)) => v
                .parse::<Status>()
                .map(|s| color::status_indicator(&s).to_string())
                .unwrap_or_default(),
            (GroupBy::Validity, Some(v)) => v
                .parse::<Validity>()
                .map(|v| color::validity_indicator(&v).to_string())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// A column heading in its colour, without the count.
    fn colored(&self, group: &Group, text: &str) -> String {
        match (self.group_by, group.value.as_deref()) {
            (GroupBy::Status, Some(v)) => match v.parse::<Status>() {
                Ok(s) => color::status_heading(&s, text),
                Err(_) => color::label(text),
            },
            _ => color::label(text),
        }
    }

    /// The one character an empty column leaves behind.
    fn thin(&self, group: &Group) -> String {
        let indicator = self.indicator(group);
        if !indicator.is_empty() {
            return color::inactive(indicator.trim());
        }
        let first = match (self.group_by, group.value.as_deref()) {
            // In-progress keeps its W (working), as it always had.
            (GroupBy::Status, Some("in-progress")) => "W".to_string(),
            // Three validities start with R, so two letters tell them apart.
            (GroupBy::Validity, Some(v)) => validity_mark(v).to_string(),
            _ => self
                .name(group)
                .trim_start_matches('(')
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_default(),
        };
        color::inactive(&first)
    }
}

/// The two letters an empty validity column leaves behind.
fn validity_mark(value: &str) -> &'static str {
    match value {
        "proposed" => "PR",
        "accepted" => "AC",
        "rejected" => "RJ",
        "replaced" => "RP",
        "retired" => "RT",
        _ => "",
    }
}

struct Col<'a> {
    group: &'a Group<'a>,
    items: Vec<&'a Item>,
}

enum ColLayout {
    Active(usize),
    Empty(usize),
}

#[derive(Clone, Copy)]
enum DisplayMode {
    Wide,
    Medium,
    Narrow,
}

/// Groups side by side, one column each. A group with nothing in it
/// leaves one thin mark.
#[allow(clippy::too_many_arguments)]
fn render_columns(
    board: &Board,
    groups: &[Group],
    all_items: &[Item],
    look: &Look,
    options: &BoardOptions,
    root: &std::path::Path,
    project_name: &str,
    project: Option<&joy_core::model::Project>,
    pinned_total: usize,
) {
    let term_width = terminal_width();
    let term_height = terminal_height();

    // Default: newest first; --reverse: oldest first (original ID order)
    let cols_all: Vec<Col> = groups
        .iter()
        .map(|g| {
            let mut items: Vec<&Item> = g.items.clone();
            if !options.reverse {
                items.reverse();
            }
            Col { group: g, items }
        })
        .collect();

    let mut layout: Vec<ColLayout> = Vec::new();
    let mut active: Vec<&Col> = Vec::new();
    for (idx, col) in cols_all.iter().enumerate() {
        if col.items.is_empty() {
            layout.push(ColLayout::Empty(idx));
        } else {
            layout.push(ColLayout::Active(active.len()));
            active.push(col);
        }
    }

    let thin_width = |idx: usize| display_width(&look.thin(cols_all[idx].group)).max(1);

    let total_slots = layout.len();
    let total_gaps = if total_slots > 1 {
        (total_slots - 1) * COL_GAP
    } else {
        0
    };
    let thin_total: usize = layout
        .iter()
        .filter_map(|slot| match slot {
            ColLayout::Empty(idx) => Some(thin_width(*idx)),
            _ => None,
        })
        .sum();
    let available_for_active = term_width.saturating_sub(total_gaps + thin_total);
    let col_width = available_for_active
        .checked_div(active.len())
        .map(|w| w.max(MIN_COL_WIDTH))
        .unwrap_or(MIN_COL_WIDTH);

    // Determine display mode based on column width
    let mode = if col_width >= 30 {
        DisplayMode::Wide
    } else if col_width >= 18 {
        DisplayMode::Medium
    } else {
        DisplayMode::Narrow
    };

    // Header
    let created = project
        .map(|p| p.created.format("%Y-%m-%d").to_string())
        .unwrap_or_default();

    let last_change = event_log::read_events(root, None, None, 1)
        .ok()
        .and_then(|events| events.into_iter().next());
    let last_str = match &last_change {
        Some(e) => {
            let date = e.timestamp.get(..10).unwrap_or(&e.timestamp);
            let user = e.user.split('@').next().unwrap_or(&e.user);
            format!("{} {}", date, user)
        }
        None => String::new(),
    };

    let sep = color::label(&"-".repeat(term_width));
    println!("{sep}");

    let mut header_parts: Vec<String> = vec![project_name.to_string()];
    if board.name != board::KANBAN {
        header_parts.push(board.name.clone());
    }
    header_parts.push(format!("since {created}"));
    if !last_str.is_empty() {
        header_parts.push(last_str);
    }
    header_parts.push(color::plural(pinned_total, look.noun));
    println!("{}", color::label(&header_parts.join(" · ")));

    println!("{sep}");

    // Column headers
    let mut col_header = String::new();
    for (i, slot) in layout.iter().enumerate() {
        if i > 0 {
            col_header.push(' ');
        }
        match slot {
            ColLayout::Active(idx) => {
                let col = active[*idx];
                let indicator = look.indicator(col.group);
                let room = col_width.saturating_sub(display_width(&indicator));
                let text = truncate_display(
                    &format!("{} ({})", look.name(col.group), col.items.len()),
                    room,
                );
                let heading = format!("{}{}", indicator, look.colored(col.group, &text));
                let w = display_width(&heading);
                col_header.push_str(&heading);
                if w < col_width {
                    col_header.push_str(&" ".repeat(col_width - w));
                }
            }
            ColLayout::Empty(idx) => col_header.push_str(&look.thin(cols_all[*idx].group)),
        }
    }
    println!("{col_header}");

    // Height: terminal minus chrome (header 3 + col header 1 + footer 2 + prompt space 7)
    let chrome_lines = 13;
    let max_body_lines = if options.all {
        usize::MAX
    } else {
        term_height.saturating_sub(chrome_lines)
    };

    let lines_per_item: usize = match mode {
        DisplayMode::Wide | DisplayMode::Narrow => 1,
        DisplayMode::Medium => 2,
    };

    let max_items_per_col = max_body_lines.checked_div(lines_per_item).unwrap_or(0);

    // Render each active column
    let rendered: Vec<Vec<String>> = active
        .iter()
        .map(|col| {
            let show_count = if options.all {
                col.items.len()
            } else {
                col.items.len().min(max_items_per_col)
            };

            let mut lines: Vec<String> = Vec::new();

            for item in col.items.iter().take(show_count) {
                // Marks after the title: blocked, and the open dialog of a job.
                let mut suffix = String::new();
                if item.is_blocked_by(all_items) {
                    suffix.push_str(&format!(" {}", color::blocked("!")));
                }
                if let Some(f) = item.job.as_ref().and_then(|j| j.feedback) {
                    suffix.push_str(&format!(" {}", color::feedback_marker(&f)));
                }

                match mode {
                    DisplayMode::Wide => {
                        // ID type prio eff title -- compact indicators only
                        let id_colored = color::id(&item.id);
                        let (_, type_colored) = color::item_type_display(&item.item_type);
                        let (_, prio_colored) = color::priority_display(&item.priority);
                        let eff_colored = color::effort_indicator(item.effort);

                        // In board: always use short form (emoji or abbr)
                        let type_short = if color::is_short() {
                            type_colored.clone()
                        } else {
                            // Force short: emoji only or abbr
                            let ind = color::item_type_indicator(&item.item_type);
                            if ind.is_empty() {
                                color::item_type_colored_short(&item.item_type)
                            } else {
                                ind.trim().to_string()
                            }
                        };
                        let prio_short = if color::is_short() {
                            prio_colored.clone()
                        } else {
                            let ind = color::priority_indicator(&item.priority);
                            if ind.is_empty() {
                                color::priority_colored_short(&item.priority)
                            } else {
                                ind.trim().to_string()
                            }
                        };

                        let prefix = format!(
                            "{} {} {} {} ",
                            id_colored, type_short, prio_short, eff_colored
                        );
                        let prefix_w = display_width(&prefix);
                        let title_space =
                            col_width.saturating_sub(prefix_w + display_width(&suffix));
                        let title = truncate_display(&item.title, title_space);
                        lines.push(format!("{prefix}{title}{suffix}"));
                    }
                    DisplayMode::Medium => {
                        // Line 1: ID + marks
                        let id_colored = color::id(&item.id);
                        lines.push(format!("{}{}", id_colored, suffix));
                        // Line 2: truncated title
                        let title = truncate_display(&item.title, col_width);
                        lines.push(title);
                    }
                    DisplayMode::Narrow => {
                        // Single line: ID only + marks
                        let id_colored = color::id(&item.id);
                        lines.push(format!("{}{}", id_colored, suffix));
                    }
                }
            }

            if show_count < col.items.len() {
                let more = col.items.len() - show_count;
                lines.push(color::label(&format!("+{more} more")));
            }

            lines
        })
        .collect();

    // Print rows side by side
    let max_lines = rendered.iter().map(|c| c.len()).max().unwrap_or(0);

    for row in 0..max_lines {
        let mut line = String::new();
        for (i, slot) in layout.iter().enumerate() {
            if i > 0 {
                line.push(' ');
            }
            match slot {
                ColLayout::Active(idx) => {
                    let col_lines = &rendered[*idx];
                    if row < col_lines.len() {
                        let cell = &col_lines[row];
                        let cell_w = display_width(cell);
                        line.push_str(cell);
                        if cell_w < col_width {
                            line.push_str(&" ".repeat(col_width - cell_w));
                        }
                    } else {
                        line.push_str(&" ".repeat(col_width));
                    }
                }
                ColLayout::Empty(idx) => {
                    line.push_str(&" ".repeat(thin_width(*idx)));
                }
            }
        }
        println!("{line}");
    }

    // Footer
    println!("{sep}");

    let mut counts: Vec<String> = Vec::new();
    let mut total_blocked = 0usize;
    for col in &active {
        counts.push(format!(
            "{} {}",
            col.items.len(),
            look.name(col.group).to_lowercase()
        ));
        total_blocked += col
            .items
            .iter()
            .filter(|i| i.is_blocked_by(all_items))
            .count();
    }
    if total_blocked > 0 {
        counts.push(format!("{total_blocked} blocked"));
    }
    println!("{}", color::label(&counts.join(" · ")));
}

/// Groups below each other, one section each, the items of a section
/// nested by parent when the board says so. The first group, of items
/// with no shown value, stands on top.
fn render_sections(
    board: &Board,
    groups: &[Group],
    all_items: &[Item],
    look: &Look,
    options: &BoardOptions,
    hide_inactive: bool,
    project_name: &str,
) {
    // Every item once, however many groups it stands in.
    let mut seen: HashSet<&str> = HashSet::new();
    let unique: Vec<&Item> = groups
        .iter()
        .flat_map(|g| g.items.iter().copied())
        .filter(|i| seen.insert(i.id.as_str()))
        .collect();
    let closed = unique.iter().filter(|i| !i.is_active()).count();
    let value_groups = groups.iter().filter(|g| g.value.is_some()).count();

    let w = terminal_width();
    let sep = color::label(&"-".repeat(w));
    println!("{sep}");
    println!(
        "{}",
        color::label(&format!(
            "{} · {} {} · {}/{} items closed",
            project_name,
            value_groups,
            plural_of(board.group_by),
            closed,
            unique.len()
        ))
    );
    println!("{sep}");

    let mut first = true;
    for group in groups {
        let mut shown: Vec<&Item> = group
            .items
            .iter()
            .copied()
            .filter(|i| !hide_inactive || i.is_active())
            .collect();
        if group.value.is_none() && shown.is_empty() {
            continue;
        }
        if options.reverse {
            shown.reverse();
        }
        if !first {
            println!();
        }
        first = false;

        println!("{}", section_heading(look, group));
        let nodes: Vec<Node> = match board.nesting {
            Nesting::ByParent => board::nest(&shown, all_items),
            Nesting::Flat => shown
                .iter()
                .map(|i| Node {
                    item: i,
                    context: false,
                    children: Vec::new(),
                })
                .collect(),
        };
        for (i, node) in nodes.iter().enumerate() {
            print_node(node, "  ", i == nodes.len() - 1);
        }
    }

    // Footer with statistics (matches board style)
    let count = |s: Status| unique.iter().filter(|i| i.status == s).count();
    let blocked = unique.iter().filter(|i| i.is_blocked_by(all_items)).count();
    let mut stats = Vec::new();
    for (n, label) in [
        (count(Status::New), "new"),
        (count(Status::Open), "open"),
        (count(Status::InProgress), "in-progress"),
        (count(Status::Review), "review"),
        (count(Status::Closed), "closed"),
        (count(Status::Deferred), "deferred"),
        (blocked, "blocked"),
    ] {
        if n > 0 {
            stats.push(format!("{n} {label}"));
        }
    }
    println!("{}", sep);
    println!("{}", color::label(&stats.join(" · ")));
}

fn plural_of(group_by: GroupBy) -> &'static str {
    match group_by {
        GroupBy::Status => "statuses",
        GroupBy::Type => "types",
        GroupBy::Priority => "priorities",
        GroupBy::Assignee => "assignees",
        GroupBy::Milestone => "milestones",
        GroupBy::Tag => "tags",
        GroupBy::Validity => "validities",
    }
}

/// `ID title (date) [closed/total]` for a milestone, `name [closed/total]`
/// for every other group.
fn section_heading(look: &Look, group: &Group) -> String {
    let counts = format!("[{}/{}]", group.closed, group.open + group.closed);
    if let (GroupBy::Milestone, Some(id)) = (look.group_by, group.value.as_deref()) {
        let (title, date) = match look.milestones.get(id) {
            Some(ms) => (
                ms.title.as_str(),
                ms.date.map(|d| format!(" ({d})")).unwrap_or_default(),
            ),
            None => ("(undefined)", String::new()),
        };
        return format!(
            "{} {}{} {}",
            color::id(id),
            color::label(title),
            color::label(&date),
            counts
        );
    }
    format!("{} {}", color::label(&look.name(group)), counts)
}

fn tree_title_width(prefix: &str, connector: &str, item: &Item) -> usize {
    let term_width = terminal_width();
    let (type_raw, _) = color::item_type_display(&item.item_type);
    let (status_raw, _) = color::status_display(&item.status);
    let (prio_raw, _) = color::priority_display(&item.priority);

    let chrome_width = display_width(prefix)
        + display_width(connector)
        + display_width(&item.id)
        + 1
        + 3
        + display_width(&type_raw)
        + 3
        + display_width(&status_raw)
        + 3
        + display_width(&prio_raw);

    term_width.saturating_sub(chrome_width)
}

fn print_node(node: &Node, prefix: &str, is_last: bool) {
    let item = node.item;
    let connector = if is_last { "└── " } else { "├── " };
    let child_prefix = if is_last {
        format!("{prefix}    ")
    } else {
        format!("{prefix}│   ")
    };

    let tree_chrome = color::label(&format!("{prefix}{connector}"));

    let title_width = tree_title_width(prefix, connector, item);
    let title = crate::commands::ls::truncate_title(&item.title, title_width);

    let (type_raw, type_colored) = color::item_type_display(&item.item_type);
    let (prio_raw, prio_colored) = color::priority_display(&item.priority);

    // Right-align attributes
    let left_raw = format!("{}{}{} {}", prefix, connector, item.id, title);
    let left_width = display_width(&left_raw);
    let attr_raw = format!(
        " [{}] [{}] [{}]",
        type_raw,
        color::status_display(&item.status).0,
        prio_raw
    );
    let attr_width = display_width(&attr_raw);
    let padding = terminal_width().saturating_sub(left_width + attr_width);
    let spacer = " ".repeat(padding);

    let dim = !item.is_active() || node.context;
    if dim {
        let (status_raw, _) = color::status_display(&item.status);
        println!(
            "{}{}",
            tree_chrome,
            color::inactive(&format!(
                "{} {}{} [{}] [{}] [{}]",
                item.id, title, spacer, type_raw, status_raw, prio_raw
            ))
        );
    } else {
        let (_, status_colored) = color::status_display(&item.status);
        println!(
            "{}{} {}{} [{}] [{}] [{}]",
            tree_chrome,
            color::id(&item.id),
            title,
            spacer,
            type_colored,
            status_colored,
            prio_colored
        );
    }

    for (ci, child) in node.children.iter().enumerate() {
        print_node(child, &child_prefix, ci == node.children.len() - 1);
    }
}

fn terminal_width() -> usize {
    #[cfg(feature = "tui")]
    {
        if let Ok((cols, _)) = crossterm::terminal::size() {
            return cols as usize;
        }
    }
    std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(80)
}

fn terminal_height() -> usize {
    #[cfg(feature = "tui")]
    {
        if let Ok((_, rows)) = crossterm::terminal::size() {
            return rows as usize;
        }
    }
    std::env::var("LINES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(24)
}

/// Measure the display width of a string, stripping ANSI escape codes.
fn display_width(s: &str) -> usize {
    let stripped = strip_ansi(s);
    unicode_width::UnicodeWidthStr::width(stripped.as_str())
}

/// Truncate a string to fit within `max_cols` display columns, appending "..." if needed.
fn truncate_display(s: &str, max_cols: usize) -> String {
    let w = unicode_width::UnicodeWidthStr::width(s);
    if w <= max_cols {
        return s.to_string();
    }
    if max_cols <= 3 {
        return ".".repeat(max_cols);
    }
    let target = max_cols - 3;
    let mut width = 0;
    let mut end = 0;
    for c in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if width + cw > target {
            break;
        }
        width += cw;
        end += c.len_utf8();
    }
    format!("{}...", &s[..end])
}

/// Shown when `joy` runs outside a project. Prints a short next-steps
/// block and, on an interactive terminal, offers to start a guided
/// init. On a pipe/CI the prompt is skipped.
fn welcome_and_maybe_init(cwd: &std::path::Path) -> Result<()> {
    println!();
    println!(
        "{}",
        color::label(&format!("joy {}", env!("CARGO_PKG_VERSION")))
    );
    println!();
    println!("No joy project here. Next steps:");
    println!("  joy init             Initialize this directory as a project");
    println!("  joy help             List all commands");
    println!("  joy tutorial         Walkthrough");
    println!();
    println!("Docs: https://joyint.com/en/joy/docs");
    println!();

    // Windows-only: offer to add the PowerShell `joy` alias so bare `joy`
    // launches this tool instead of the Game Controllers panel (JOY-01C3-90).
    // No-op off Windows / outside PowerShell / when already set.
    crate::ps_alias::offer_alias_fix();

    if !prompt::is_interactive() {
        return Ok(());
    }

    if !prompt::ask_yn("Initialize a project here?", false)? {
        return Ok(());
    }

    let default_name = cwd
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .to_string();
    let name = prompt::ask_text("Name", Some(&default_name))?;
    let acronym_default = derive_acronym(&name);
    let acronym = prompt::ask_text("Acronym", Some(&acronym_default))?;

    // A person is at the terminal and is being asked, so git config may
    // offer an address; it decides nothing.
    let git_email = joy_core::identity::git_config_prefill();
    let user = prompt::ask_text("User", git_email.as_deref())?;
    let language = prompt::ask_text("Language (e.g. en, de)", Some("en"))?;

    println!();
    // The answer takes the place of the global `--user` for the rest of
    // this run (JOY_USER): the founding, and the AI setup offered below,
    // act as the person just named.
    std::env::set_var("JOY_USER", user.trim());
    init_cmd::run(InitArgs {
        command: None,
        name: Some(name),
        acronym: Some(acronym),
        language: Some(language),
        anonymous: false,
    })?;

    if prompt::ask_yn("Initialize AI tools now?", false)? {
        println!();
        ai_cmd::run_init_default()?;
    }

    Ok(())
}

/// Derive a short uppercase acronym from a project name. The full
/// acronym logic lives in joy-core and runs again inside init::init()
/// if we pass the name without an acronym. This helper only exists to
/// show the user a realistic default in the prompt.
fn derive_acronym(name: &str) -> String {
    let letters: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.chars().next())
        .take(4)
        .collect::<String>()
        .to_uppercase();
    if letters.len() >= 2 {
        letters
    } else {
        name.chars()
            .filter(|c| c.is_ascii_alphabetic())
            .take(3)
            .collect::<String>()
            .to_uppercase()
    }
}

fn strip_ansi(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut in_escape = false;
    for c in s.chars() {
        if in_escape {
            if c.is_ascii_alphabetic() {
                in_escape = false;
            }
            continue;
        }
        if c == '\x1b' {
            in_escape = true;
            continue;
        }
        result.push(c);
    }
    result
}

#[derive(serde::Serialize)]
struct BoardPayload {
    /// The ID of a saved board; a fixed board has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    board: String,
    group: String,
    groups: Vec<GroupPayload>,
}

#[derive(serde::Serialize)]
struct GroupPayload {
    value: Option<String>,
    count: usize,
    open: usize,
    closed: usize,
    items: Vec<Item>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(board: &Board) -> Look<'_> {
        Look::new(board, &[])
    }

    #[test]
    fn empty_validity_columns_leave_two_letters_that_differ() {
        let marks: Vec<&str> = ["proposed", "accepted", "rejected", "replaced", "retired"]
            .iter()
            .map(|v| validity_mark(v))
            .collect();
        assert_eq!(marks, ["PR", "AC", "RJ", "RP", "RT"]);
    }

    #[test]
    fn the_first_group_is_named_after_what_it_lacks() {
        let first = Group {
            value: None,
            items: Vec::new(),
            open: 0,
            closed: 0,
        };
        let roadmap = Board::roadmap();
        assert_eq!(look(&roadmap).name(&first), "(no milestone)");
        let decisions = Board::decisions();
        assert_eq!(look(&decisions).name(&first), "(no validity)");
        let mut by_assignee = Board::kanban();
        by_assignee.group_by = GroupBy::Assignee;
        assert_eq!(look(&by_assignee).name(&first), "(unassigned)");
    }

    #[test]
    fn a_board_names_what_it_holds() {
        assert_eq!(look(&Board::kanban()).noun, "item");
        assert_eq!(look(&Board::jobs()).noun, "job");
        assert_eq!(look(&Board::decisions()).noun, "decision");
        assert_eq!(look(&Board::ideas()).noun, "idea");
        assert!(look(&Board::jobs()).empty_message().starts_with("No jobs."));
    }

    #[test]
    fn status_groups_keep_their_headings_and_the_working_letter() {
        let kanban = Board::kanban();
        let g = |v: &str| Group {
            value: Some(v.to_string()),
            items: Vec::new(),
            open: 0,
            closed: 0,
        };
        let l = look(&kanban);
        assert_eq!(l.name(&g("in-progress")), "IN-PROGRESS");
        assert_eq!(l.name(&g("new")), "NEW");
    }

    #[test]
    fn section_headings_carry_closed_over_total() {
        let roadmap = Board::roadmap();
        let l = look(&roadmap);
        let group = Group {
            value: Some("X-MS-01".to_string()),
            items: Vec::new(),
            open: 2,
            closed: 1,
        };
        let heading = strip_ansi(&section_heading(&l, &group));
        assert_eq!(heading, "X-MS-01 (undefined) [1/3]");
        let first = Group {
            value: None,
            items: Vec::new(),
            open: 1,
            closed: 0,
        };
        assert_eq!(
            strip_ansi(&section_heading(&l, &first)),
            "(no milestone) [0/1]"
        );
    }
}

#[derive(serde::Serialize)]
struct BoardListPayload {
    total: usize,
    boards: Vec<BoardListEntry>,
}

#[derive(serde::Serialize)]
struct BoardListEntry {
    /// None for a fixed board.
    id: Option<String>,
    name: String,
    group: String,
    whose: &'static str,
    /// How many members a saved board has.
    members: Option<usize>,
}
