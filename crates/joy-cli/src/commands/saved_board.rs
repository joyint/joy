// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `joy board add|ls|show|edit|rm|share|unshare` (JOY-02E8-AC, ADR
//! JI-01AA-CE): the commands that manage saved boards, shaped like
//! `joy milestone`. What a person may read and write is decided in
//! joy-core ([`joy_core::saved_board`]); this file asks and says.

use anyhow::{bail, Result};
use clap::Args;

use joy_core::board::{self, Board, GroupBy};
use joy_core::event_log::{log_event_as, EventType};
use joy_core::guard::Action;
use joy_core::member_ref::MemberRef;
use joy_core::model::project::Project;
use joy_core::saved_board::{self as boards, Found, NewBoard, SavedBoard, StoredFilter, Viewer};
use joy_core::store;

use crate::color;
use crate::commands::filter_args::FilterArgs;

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

    /// Show children under their parents
    #[arg(long)]
    tree: bool,

    /// Show the board to everyone
    #[arg(long)]
    everyone: bool,

    #[command(flatten)]
    filter: FilterArgs,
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

    /// Show children under their parents
    #[arg(long, conflicts_with = "no_tree")]
    tree: bool,

    /// Show items flat
    #[arg(long)]
    no_tree: bool,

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

    /// Member (email, or the name of an AI member)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_member))]
    member: String,
}

fn parse_group(s: &str) -> Result<GroupBy> {
    s.parse::<GroupBy>().map_err(|e| anyhow::anyhow!(e))
}

/// The IDs of the project's milestones in the order boards show them.
fn known_milestones(root: &std::path::Path) -> Result<Vec<String>> {
    Ok(
        joy_core::milestones::in_board_order(joy_core::milestones::load_milestones(root)?)
            .into_iter()
            .map(|m| m.id)
            .collect(),
    )
}

/// The project root, from where the command runs.
fn root() -> Result<std::path::PathBuf> {
    let cwd = std::env::current_dir()?;
    store::find_project_root(&cwd).ok_or_else(|| joy_core::error::JoyError::NotInitialized.into())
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

/// The error for a name that is a fixed board, where a saved board is
/// needed.
fn refuse_fixed(key: &str, what: &str) -> Result<()> {
    if let Some(fixed) = Board::fixed(key) {
        bail!("{} is a fixed board and cannot be {what}", fixed.name);
    }
    Ok(())
}

/// The lines that list what the caller sees, after an error.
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

fn ambiguous(key: &str, several: &[&SavedBoard]) -> anyhow::Error {
    let mut out = format!("{key} fits several boards, give one ID:");
    for b in several {
        out.push_str(&format!("\n  {}  {}", b.id, b.name));
    }
    anyhow::anyhow!(out)
}

/// The saved board `id` names among those the caller sees, for a
/// command that writes.
fn saved_by_id(all: &[SavedBoard], viewer: &Viewer, id: &str) -> Result<SavedBoard> {
    match boards::find_by_id(all, viewer, id) {
        Found::Saved(b) => Ok(b.clone()),
        Found::Several(several) => Err(ambiguous(id, &several)),
        _ => bail!("unknown board: {id}\n{}", what_you_see(all, viewer)),
    }
}

fn log(root: &std::path::Path, kind: EventType, id: &str, user: &str) {
    log_event_as(root, kind, id, None, user);
}

/// The filter options of a call as the file holds them: members as IDs.
fn pinned(filter: &FilterArgs, root: &std::path::Path, project: &Project) -> Result<StoredFilter> {
    StoredFilter::from_spec(&filter.to_spec(root, true)?)
        .with_member_ids(project)
        .map_err(|e| anyhow::anyhow!(e))
}

/// A project whose members are still in project.yaml has no member IDs,
/// and a board belongs to member IDs: the project is updated first, the
/// way every command that needs the update asks for it.
fn needs_member_ids(root: &std::path::Path) -> Result<()> {
    let project = store::load_project(root)?;
    if project.member_layout() == joy_core::model::project::MemberLayout::InProject {
        crate::migrations::needed_for(root, "Saved boards")?;
    }
    Ok(())
}

/// The groups of a board as the file holds them: on an assignee board
/// the members as IDs.
fn stored_groups(group: GroupBy, given: &[String], project: &Project) -> Result<Vec<String>> {
    if group == GroupBy::Assignee {
        boards::ids_of(project, given).map_err(|e| anyhow::anyhow!(e))
    } else {
        Ok(given.to_vec())
    }
}

pub fn add(args: AddArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;
    needs_member_ids(&ctx.root)?;
    crate::auth_gate::enforce(&mut ctx, &Action::ChangeBoard, "board")?;
    if args.everyone {
        crate::auth_gate::enforce(&mut ctx, &Action::OpenBoardToAll, "board")?;
    }

    let project = store::load_project(&ctx.root)?;
    let viewer = Viewer::of(&project, ctx.identity.member.id());
    let group = parse_group(&args.group)?;
    let items = joy_core::items::load_items(&ctx.root)?;
    let groups = if args.groups == ["none"] {
        Vec::new()
    } else if args.groups.is_empty() {
        boards::starting_groups(group, ctx.identity.member.id(), &items, &|key| {
            MemberRef::new(key).display()
        })
    } else {
        args.groups.clone()
    };
    let new = NewBoard {
        name: args.name.clone(),
        group,
        groups: stored_groups(group, &groups, &project)?,
        filter: pinned(&args.filter, &ctx.root, &project)?,
        list: args.list,
        tree: args.tree,
        everyone: args.everyone,
    };

    let acronym = store::load_acronym(&ctx.root)?;
    let id = boards::next_id(&ctx.root, &acronym, &args.name)?;
    let saved = SavedBoard::create(id.clone(), new, &viewer)?;
    boards::check_milestones(&saved, &known_milestones(&ctx.root)?)?;
    boards::save(&ctx.root, &saved)?;

    let log_user = ctx.log_user();
    log(&ctx.root, EventType::BoardCreated, &id, &log_user);

    if crate::output::is_json() {
        crate::output::emit(&saved)?;
    } else {
        println!("Created {} {}", color::id(&id), saved.name);
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("board add {id} {}", saved.name),
        &log_user,
    );
    Ok(())
}

pub fn ls() -> Result<()> {
    let root = root()?;
    let all = boards::load_all(&root)?;
    let viewer = viewer_of(&root);
    let entries = boards::list(&all, &viewer);

    if crate::output::is_json() {
        let list: Vec<ListEntry> = entries
            .iter()
            .map(|e| ListEntry {
                id: e.id.clone(),
                name: e.name.clone(),
                group: e.group.to_string(),
                whose: match e.whose {
                    boards::Whose::Fixed => "fixed",
                    boards::Whose::Everyone => "everyone",
                    boards::Whose::Own => "own",
                    boards::Whose::Shared(_) => "shared",
                },
                members: all
                    .iter()
                    .find(|b| Some(&b.id) == e.id.as_ref())
                    .map(|b| b.members.len()),
            })
            .collect();
        return crate::output::emit(ListPayload {
            total: list.len(),
            boards: list,
        });
    }

    // A fixed board has no ID: its name stands in the first column.
    let cell = |e: &boards::Entry| e.id.clone().unwrap_or_else(|| e.name.clone());
    let w_id = entries
        .iter()
        .map(|e| cell(e).len())
        .max()
        .unwrap_or(2)
        .max(2);
    let w_name = entries
        .iter()
        .map(|e| e.name.len())
        .max()
        .unwrap_or(4)
        .max(4);
    let w_group = 9usize;
    let w = color::terminal_width();
    println!("{}", color::label(&"-".repeat(w)));
    println!(
        "{}  {}  {}  {}",
        color::label(&format!("{:<w_id$}", "ID")),
        color::label(&format!("{:<w_name$}", "NAME")),
        color::label(&format!("{:<w_group$}", "GROUP")),
        color::label("WHOSE")
    );
    println!("{}", color::label(&"-".repeat(w)));
    for e in &entries {
        let id_cell = format!("{:<w_id$}", cell(e));
        println!(
            "{}  {:<w_name$}  {:<w_group$}  {}",
            if e.id.is_some() {
                color::id(&id_cell)
            } else {
                color::label(&id_cell)
            },
            e.name,
            e.group.to_string(),
            color::label(&e.whose.to_string()),
        );
    }
    println!("{}", color::label(&"-".repeat(w)));
    println!("{}", color::label(&color::plural(entries.len(), "board")));
    Ok(())
}

pub fn show(args: crate::BoardShowArgs) -> Result<()> {
    let root = root()?;
    let all = boards::load_all(&root)?;
    let viewer = viewer_of(&root);

    let found = boards::find(&all, &viewer, &args.board);
    let (mut saved, fixed) = match found {
        Found::Fixed(b) => (None, Some(*b)),
        Found::Saved(b) => (Some(b.clone()), None),
        Found::Several(several) => return Err(ambiguous(&args.board, &several)),
        Found::Unknown => bail!(
            "unknown board: {}\n{}",
            args.board,
            what_you_see(&all, &viewer)
        ),
    };

    if args.pin {
        let Some(board) = saved.as_mut() else {
            bail!("{} is a fixed board and cannot be pinned", args.board);
        };
        needs_member_ids(&root)?;
        let project = store::load_project(&root)?;
        let filter = pinned(&args.options.filter, &root, &project)?;
        if filter.is_empty() {
            bail!("nothing to pin: name the filter options to write into the board");
        }
        let mut ctx = crate::crypt_session::load_context()?;
        crate::auth_gate::enforce(&mut ctx, &Action::ChangeBoard, &board.id)?;
        board.ensure_writable(&Viewer::of(&project, ctx.identity.member.id()))?;
        board.filter.pin(&filter);
        boards::update(&ctx.root, board)?;
        let log_user = ctx.log_user();
        log(&ctx.root, EventType::BoardUpdated, &board.id, &log_user);
        eprintln!("Pinned the filter to {} {}", board.id, board.name);
        joy_core::git_ops::auto_git_post_command(
            &ctx.root,
            &format!("board edit {} {}", board.id, board.name),
            &log_user,
        );
    }

    match (saved, fixed) {
        (Some(b), _) => {
            let project = store::load_project(&root)?;
            crate::commands::board::show_board(
                b.to_board(&project),
                &args.options,
                false,
                Some(&b.id),
            )?;
            // when and by whom, as `joy show` says it for an item
            if let Some(created) = b.created {
                let date = color::label(&created.format("%Y-%m-%d %H:%M").to_string());
                let by = b
                    .created_by
                    .as_deref()
                    .map(|id| boards::member_key_of(&project, id).unwrap_or_else(|| id.to_string()))
                    .map(|key| joy_core::member_ref::MemberRef::new(key).display());
                if !crate::output::is_json() {
                    match by {
                        Some(by) => println!(
                            "{} {} by {}",
                            color::label("Created:"),
                            date,
                            color::user(&by)
                        ),
                        None => println!("{} {}", color::label("Created:"), date),
                    }
                }
            }
            Ok(())
        }
        (None, Some(b)) => crate::commands::board::show_board(b, &args.options, false, None),
        (None, None) => unreachable!("a board was found"),
    }
}

pub fn edit(args: EditArgs) -> Result<()> {
    if args.groups.as_ref().is_some_and(|g| g.is_empty()) {
        return ls_groups(&args);
    }
    refuse_fixed(&args.id, "edited")?;
    let mut ctx = crate::crypt_session::load_context()?;
    needs_member_ids(&ctx.root)?;
    crate::auth_gate::enforce(&mut ctx, &Action::ChangeBoard, &args.id)?;
    if args.everyone || args.no_everyone {
        crate::auth_gate::enforce(&mut ctx, &Action::OpenBoardToAll, &args.id)?;
    }

    let project = store::load_project(&ctx.root)?;
    let viewer = Viewer::of(&project, ctx.identity.member.id());
    let all = boards::load_all(&ctx.root)?;
    let mut saved = saved_by_id(&all, &viewer, &args.id)?;
    saved.ensure_writable(&viewer)?;

    let mut changed = false;
    if let Some(name) = args.name {
        saved.name = name.trim().to_string();
        changed = true;
    }
    if let Some(group) = &args.group {
        saved.group = parse_group(group)?;
        changed = true;
    }
    if let Some(given) = &args.groups {
        saved.groups = if given == &["none"] {
            Vec::new()
        } else {
            stored_groups(saved.group, given, &project)?
        };
        changed = true;
    }
    if !args.add_group.is_empty() || !args.rm_group.is_empty() {
        // A board with no listed groups shows every value: adding or
        // removing starts from that list.
        let known = known_milestones(&ctx.root)?;
        let mut list = if saved.groups.is_empty() {
            let items = joy_core::items::load_items(&ctx.root)?;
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
        for value in stored_groups(saved.group, &args.add_group, &project)? {
            if !list.contains(&value) {
                list.push(value);
            }
        }
        for value in stored_groups(saved.group, &args.rm_group, &project)? {
            if !list.contains(&value) {
                bail!("{value} is not a group of this board");
            }
            list.retain(|v| *v != value);
        }
        if list.is_empty() {
            bail!("a board needs at least one group: use --groups none for every value");
        }
        saved.groups = list;
        changed = true;
    }
    if args.tiles || args.list {
        saved.list = args.list;
        changed = true;
    }
    if args.tree || args.no_tree {
        saved.tree = args.tree;
        changed = true;
    }
    if args.everyone || args.no_everyone {
        saved.set_everyone(args.everyone, &viewer)?;
        changed = true;
    }
    let filter = pinned(&args.filter, &ctx.root, &project)?;
    let name_of = |id: &str| {
        boards::member_key_of(&project, id)
            .map(|key| MemberRef::new(&key).display())
            .unwrap_or_else(|| id.to_string())
    };
    if args.pin {
        if filter.is_empty() {
            bail!("nothing to pin: name the filter options to write into the board");
        }
        saved.filter.pin(&filter);
        changed = true;
    } else if args.unpin {
        if filter.is_empty() {
            let pinned = saved.filter.describe(&name_of);
            if pinned.is_empty() {
                bail!("nothing to unpin: the board pins nothing");
            }
            bail!("nothing to unpin: name the filter options to take back (pinned: {pinned})");
        }
        saved
            .filter
            .unpin(&filter)
            .map_err(|e| anyhow::anyhow!(e))?;
        changed = true;
    } else if !filter.is_empty() {
        bail!("filter options are written into the board with --pin and taken back with --unpin");
    }

    if !changed {
        println!(
            "Nothing to change. Use flags like --name, --group, --groups, --add-group, --list, --tree."
        );
        return Ok(());
    }
    saved.validate()?;
    boards::check_milestones(&saved, &known_milestones(&ctx.root)?)?;
    boards::update(&ctx.root, &saved)?;

    let log_user = ctx.log_user();
    log(&ctx.root, EventType::BoardUpdated, &saved.id, &log_user);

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
        || args.tree
        || args.no_tree
        || args.everyone
        || args.no_everyone
        || args.pin
        || args.unpin
        || !FilterArgs::is_empty(&args.filter);
    if changes {
        bail!("listing the groups changes nothing: give --groups alone");
    }
    let all = boards::load_all(&root)?;
    let viewer = viewer_of(&root);
    match boards::find(&all, &viewer, &args.id) {
        Found::Fixed(b) => crate::commands::board::list_groups(&b, None),
        Found::Saved(b) => {
            let project = store::load_project(&root)?;
            crate::commands::board::list_groups(&b.to_board(&project), Some(&b.id))
        }
        Found::Several(several) => Err(ambiguous(&args.id, &several)),
        Found::Unknown => bail!(
            "unknown board: {}\n{}",
            args.id,
            what_you_see(&all, &viewer)
        ),
    }
}

pub fn rm(args: RmArgs) -> Result<()> {
    refuse_fixed(&args.id, "removed")?;
    let mut ctx = crate::crypt_session::load_context()?;
    needs_member_ids(&ctx.root)?;
    crate::auth_gate::enforce(&mut ctx, &Action::ChangeBoard, &args.id)?;

    let project = store::load_project(&ctx.root)?;
    let viewer = Viewer::of(&project, ctx.identity.member.id());
    let all = boards::load_all(&ctx.root)?;
    let saved = saved_by_id(&all, &viewer, &args.id)?;
    saved.ensure_writable(&viewer)?;

    if !args.force {
        eprint!(
            "Delete board {} {}? (y/N): ",
            color::id(&saved.id),
            saved.name
        );
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            println!("Cancelled.");
            return Ok(());
        }
    }

    boards::delete(&ctx.root, &saved.id)?;

    let log_user = ctx.log_user();
    log(&ctx.root, EventType::BoardDeleted, &saved.id, &log_user);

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

pub fn share(args: ShareArgs) -> Result<()> {
    refuse_fixed(&args.id, "shared")?;
    change_members(args, true)
}

pub fn unshare(args: ShareArgs) -> Result<()> {
    refuse_fixed(&args.id, "shared")?;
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
    crate::auth_gate::enforce(&mut ctx, &Action::ChangeBoard, &args.id)?;

    let project = store::load_project(&ctx.root)?;
    let viewer = Viewer::of(&project, ctx.identity.member.id());
    let all = boards::load_all(&ctx.root)?;
    let mut saved = saved_by_id(&all, &viewer, &args.id)?;
    saved.ensure_writable(&viewer)?;

    let member_id = boards::member_id_of(&project, &args.member).map_err(|e| anyhow::anyhow!(e))?;
    let name = who(&project, &member_id);

    if add {
        if !saved.share(&member_id, &viewer)? {
            if crate::output::is_json() {
                return crate::output::emit(&saved);
            }
            println!("{} is already a member of {}.", name, color::id(&saved.id));
            return Ok(());
        }
    } else {
        saved.unshare(&member_id, &viewer)?;
    }
    boards::update(&ctx.root, &saved)?;

    let log_user = ctx.log_user();
    log(&ctx.root, EventType::BoardUpdated, &saved.id, &log_user);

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

#[derive(serde::Serialize)]
struct ListPayload {
    total: usize,
    boards: Vec<ListEntry>,
}

#[derive(serde::Serialize)]
struct ListEntry {
    /// None for a fixed board.
    id: Option<String>,
    name: String,
    group: String,
    whose: &'static str,
    /// How many members a saved board has.
    members: Option<usize>,
}
