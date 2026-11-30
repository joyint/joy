// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `joy board add|ls|show|edit|rm|share|unshare` (JOY-02E8-AC, ADR
//! JI-01AA-CE): the commands that manage saved boards, shaped like
//! `joy milestone`. What a person may read and write is decided in
//! joy-core ([`joy_core::saved_board`]); this file asks and says.

use std::cell::RefCell;

use anyhow::{bail, Result};
use clap::Args;

use joy_core::board_ops::{self as ops, OpError, OpKind, OpResult};
use joy_core::context::Context;
use joy_core::guard::Action;
use joy_core::identity::Identity;
use joy_core::member_ref::MemberRef;
use joy_core::model::project::Project;
use joy_core::saved_board::{self as boards, Found, SavedBoard, Viewer};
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

/// A refusal of joy-core's board calls as this command reports it.
fn failed(e: OpError) -> anyhow::Error {
    if e.kind == OpKind::Unchanged {
        return NothingToChange.into();
    }
    anyhow::anyhow!(e.message)
}

/// An edit that asked for nothing: said in a line, not a failure.
#[derive(Debug)]
struct NothingToChange;

impl std::fmt::Display for NothingToChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("nothing to change")
    }
}

impl std::error::Error for NothingToChange {}

fn is_unchanged(e: &anyhow::Error) -> bool {
    e.downcast_ref::<NothingToChange>().is_some()
}

/// A project whose members are still in project.yaml has no member IDs,
/// and a board belongs to member IDs: the project is updated first, the
/// way every command that needs the update asks for it.
fn needs_member_ids(root: &std::path::Path) -> Result<()> {
    let project = store::load_project(root)?;
    if ops::needs_member_ids(&project).is_err() {
        crate::migrations::needed_for(root, "Saved boards")?;
    }
    Ok(())
}

/// A write of joy-core's board calls, with this command's guard gate: the
/// authentication the guard asks for and its refusal as the CLI reports it
/// stay here, everything a board is and refuses lives in joy-core.
fn write<T>(
    ctx: &mut Context,
    call: impl FnOnce(&std::path::Path, &Identity, ops::Gate) -> OpResult<T>,
) -> Result<T> {
    let root = ctx.root.clone();
    let identity = ctx.identity.clone();
    let refused: RefCell<Option<anyhow::Error>> = RefCell::new(None);
    let ctx = RefCell::new(ctx);
    let gate = |action: &Action, target: &str| -> OpResult<()> {
        crate::auth_gate::enforce(&mut ctx.borrow_mut(), action, target).map_err(|e| {
            let message = e.to_string();
            *refused.borrow_mut() = Some(e);
            OpError {
                kind: OpKind::Guard,
                message,
            }
        })
    };
    match call(&root, &identity, &gate) {
        Ok(done) => Ok(done),
        Err(e) => Err(refused.into_inner().unwrap_or_else(|| failed(e))),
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

pub fn add(args: AddArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;
    needs_member_ids(&ctx.root)?;

    let saved = write(&mut ctx, |root, identity, gate| {
        ops::create(
            root,
            identity,
            gate,
            &ops::CreateBoard {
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
        Found::Several(several) => return Err(failed(ops::ambiguous(&args.board, &several))),
        Found::Unknown => return Err(failed(ops::unknown(&args.board, &all, &viewer))),
    };

    if args.pin {
        let Some(board) = saved.as_ref() else {
            ops::refuse_fixed(&args.board, "pinned").map_err(failed)?;
            unreachable!("a fixed board was refused");
        };
        let id = board.id.clone();
        needs_member_ids(&root)?;
        let mut ctx = crate::crypt_session::load_context()?;
        let pinned = write(&mut ctx, |root, identity, gate| {
            ops::edit(
                root,
                identity,
                gate,
                &ops::EditBoard {
                    id: id.clone(),
                    pin: Some(args.options.filter.words()),
                    ..Default::default()
                },
            )
        })?;
        let log_user = ctx.log_user();
        eprintln!("Pinned the filter to {} {}", pinned.id, pinned.name);
        joy_core::git_ops::auto_git_post_command(
            &ctx.root,
            &format!("board edit {} {}", pinned.id, pinned.name),
            &log_user,
        );
        saved = Some(pinned);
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
    ops::refuse_fixed(&args.id, "edited").map_err(failed)?;
    let mut ctx = crate::crypt_session::load_context()?;
    needs_member_ids(&ctx.root)?;
    if !args.pin && !args.unpin && !FilterArgs::is_empty(&args.filter) {
        bail!("filter options are written into the board with --pin and taken back with --unpin");
    }

    let saved = write(&mut ctx, |root, identity, gate| {
        ops::edit(
            root,
            identity,
            gate,
            &ops::EditBoard {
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
    });
    let saved = match saved {
        Ok(saved) => saved,
        Err(e) if is_unchanged(&e) => {
            println!(
                "Nothing to change. Use flags like --name, --group, --groups, --add-group, --list."
            );
            return Ok(());
        }
        Err(e) => return Err(e),
    };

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
    let all = boards::load_all(&root)?;
    let viewer = viewer_of(&root);
    match boards::find(&all, &viewer, &args.id) {
        Found::Fixed(b) => crate::commands::board::list_groups(&b, None),
        Found::Saved(b) => {
            let project = store::load_project(&root)?;
            crate::commands::board::list_groups(&b.to_board(&project), Some(&b.id))
        }
        Found::Several(several) => Err(failed(ops::ambiguous(&args.id, &several))),
        Found::Unknown => Err(failed(ops::unknown(&args.id, &all, &viewer))),
    }
}

pub fn rm(args: RmArgs) -> Result<()> {
    ops::refuse_fixed(&args.id, "removed").map_err(failed)?;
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
        ops::delete_asking(root, identity, gate, &args.id, &ask)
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

pub fn share(args: ShareArgs) -> Result<()> {
    ops::refuse_fixed(&args.id, "shared").map_err(failed)?;
    change_members(args, true)
}

pub fn unshare(args: ShareArgs) -> Result<()> {
    ops::refuse_fixed(&args.id, "shared").map_err(failed)?;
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
        ops::change_members(root, identity, gate, &args.id, &args.member, add)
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
