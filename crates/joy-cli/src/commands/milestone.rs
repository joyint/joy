// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use anyhow::Result;
use chrono::NaiveDate;
use clap::{Args, Subcommand};

use joy_core::guard::Action;
use joy_core::items;
use joy_core::milestones;
use joy_core::model::milestone::Milestone;
use joy_core::store;

use super::ls::effective_milestone;
use crate::color;

#[derive(Args)]
pub struct MilestoneArgs {
    #[command(subcommand)]
    command: MilestoneCommand,
}

#[derive(Subcommand)]
enum MilestoneCommand {
    /// Create a new milestone
    Add(AddArgs),
    /// List milestones
    Ls,
    /// Show milestone details with progress
    Show(ShowArgs),
    /// Delete a milestone
    Rm(RmArgs),
    /// Link an item to a milestone
    Link(LinkArgs),
    /// Modify a milestone
    Edit(EditArgs),
    /// Unlink an item from its milestone
    Unlink(UnlinkArgs),
}

#[derive(Args)]
struct AddArgs {
    /// Milestone title
    title: String,

    /// Target date (YYYY-MM-DD)
    #[arg(long)]
    date: Option<String>,

    /// Description; without a value the editor opens
    #[arg(short, long, num_args = 0..=1)]
    description: Option<Option<String>>,
}

#[derive(Args)]
struct EditArgs {
    /// Milestone ID (e.g. MS-01)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_item_id))]
    id: String,

    /// New title
    #[arg(short, long)]
    title: Option<String>,

    /// New target date (YYYY-MM-DD, use "none" to remove)
    #[arg(long)]
    date: Option<String>,

    /// New description (use "none" to remove); without a value the editor opens on the current one
    #[arg(short, long, num_args = 0..=1)]
    description: Option<Option<String>>,
}

#[derive(Args)]
struct ShowArgs {
    /// Milestone ID (e.g. MS-01)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_item_id))]
    id: String,
}

#[derive(Args)]
struct RmArgs {
    /// Milestone ID (e.g. MS-01)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_item_id))]
    id: String,

    /// Skip confirmation
    #[arg(long)]
    force: bool,
}

#[derive(Args)]
struct LinkArgs {
    /// Item ID to link
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_item_id))]
    item_id: String,

    /// Milestone ID to link to
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_item_id))]
    ms_id: String,
}

#[derive(Args)]
struct UnlinkArgs {
    /// Item ID to unlink from its milestone
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_item_id))]
    item_id: String,
}

pub fn run(args: MilestoneArgs) -> Result<()> {
    match args.command {
        MilestoneCommand::Add(a) => run_add(a),
        MilestoneCommand::Ls => run_ls(),
        MilestoneCommand::Show(a) => run_show(a),
        MilestoneCommand::Rm(a) => run_rm(a),
        MilestoneCommand::Edit(a) => run_edit(a),
        MilestoneCommand::Link(a) => run_link(a),
        MilestoneCommand::Unlink(a) => run_unlink(a),
    }
}

fn run_add(args: AddArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;

    crate::auth_gate::enforce(&mut ctx, &Action::ManageMilestone, "milestone")?;

    let acronym = store::load_acronym(&ctx.root)?;
    let id = milestones::next_id(&ctx.root, &acronym, &args.title)?;
    let mut ms = Milestone::new(id.clone(), args.title);

    if let Some(ref date_str) = args.date {
        ms.date = Some(
            NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
                .map_err(|_| anyhow::anyhow!("invalid date format, use YYYY-MM-DD"))?,
        );
    }

    ms.description = crate::editor::text_option(args.description, "", "description")?;

    milestones::save_milestone(&ctx.root, &ms)?;

    let log_user = ctx.log_user();
    joy_core::event_log::log_event_as(
        &ctx.root,
        joy_core::event_log::EventType::MilestoneCreated,
        &id,
        None,
        &log_user,
    );

    if crate::output::is_json() {
        crate::output::emit(&ms)?;
    } else {
        println!("Created {} {}", color::id(&id), ms.title);
        if let Some(date) = ms.date {
            println!("  Date: {date}");
        }
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("milestone add {id} {}", ms.title),
        &log_user,
    );

    Ok(())
}

fn run_ls() -> Result<()> {
    let ctx = crate::crypt_session::load_context()?;

    let milestones = milestones::load_milestones(&ctx.root)?;
    let all_items = items::load_items(&ctx.root)?;

    if crate::output::is_json() {
        let entries: Vec<MilestoneListEntry> = milestones
            .iter()
            .map(|ms| {
                let linked: Vec<_> = all_items
                    .iter()
                    .filter(|i| effective_milestone(i, &all_items) == Some(&ms.id))
                    .collect();
                let closed = linked.iter().filter(|i| !i.is_active()).count();
                MilestoneListEntry {
                    id: ms.id.clone(),
                    title: ms.title.clone(),
                    date: ms.date.map(|d| d.to_string()),
                    total: linked.len(),
                    closed,
                }
            })
            .collect();
        return crate::output::emit(MilestoneListPayload {
            total: entries.len(),
            milestones: entries,
        });
    }

    if milestones.is_empty() {
        println!("No milestones.");
        return Ok(());
    }

    let w = color::terminal_width();
    println!("{}", color::header("Milestones"));

    for ms in &milestones {
        let linked: Vec<_> = all_items
            .iter()
            .filter(|i| effective_milestone(i, &all_items) == Some(&ms.id))
            .collect();
        let closed = linked.iter().filter(|i| !i.is_active()).count();
        let total = linked.len();

        let date_str = ms.date.map(|d| format!(" ({d})")).unwrap_or_default();

        let progress = if total > 0 {
            format!(" [{closed}/{total}]")
        } else {
            String::new()
        };

        println!(
            "  {} {}{}{}",
            color::id(&ms.id),
            ms.title,
            color::label(&date_str),
            progress
        );
    }

    println!("{}", color::label(&"-".repeat(w)));
    println!(
        "{}",
        color::label(&color::plural(milestones.len(), "milestone"))
    );

    Ok(())
}

fn run_show(args: ShowArgs) -> Result<()> {
    let ctx = crate::crypt_session::load_context()?;

    let ms = milestones::load_milestone(&ctx.root, &args.id)?;
    let all_items = items::load_items(&ctx.root)?;
    let linked: Vec<_> = all_items
        .iter()
        .filter(|i| effective_milestone(i, &all_items) == Some(&ms.id))
        .collect();

    if crate::output::is_json() {
        let closed = linked.iter().filter(|i| !i.is_active()).count();
        return crate::output::emit(MilestoneShowPayload {
            id: ms.id.clone(),
            title: ms.title.clone(),
            date: ms.date.map(|d| d.to_string()),
            description: ms.description.clone(),
            total: linked.len(),
            closed,
            items: linked.iter().map(|i| (*i).clone()).collect(),
        });
    }

    let w = color::terminal_width();
    println!("{}", color::label(&"-".repeat(w)));
    println!("{} {}", color::id(&ms.id), color::label(&ms.title));
    println!("{}", color::label(&"-".repeat(w)));

    if let Some(date) = ms.date {
        println!("{} {date}", color::label("Date:"));
    }

    if let Some(ref desc) = ms.description {
        println!("\n{}", desc.trim_end());
    }

    let closed = linked.iter().filter(|i| !i.is_active()).count();
    let total = linked.len();
    let blocked: Vec<_> = linked
        .iter()
        .filter(|i| i.is_blocked_by(&all_items))
        .collect();

    println!(
        "\n{} {closed}/{total} items closed",
        color::label("Progress:")
    );

    if !blocked.is_empty() {
        println!(
            "\n{} ({} blocked):",
            color::blocked("Risks"),
            color::plural(blocked.len(), "item")
        );
        for item in &blocked {
            println!(
                "  {} {} [{}]",
                color::id(&item.id),
                item.title,
                color::status(&item.status)
            );
            for dep_id in &item.deps {
                if let Some(dep) = all_items.iter().find(|i| i.id == *dep_id) {
                    if dep.is_active() {
                        println!(
                            "    {} {} {} [{}]",
                            color::label("blocked by"),
                            color::id(&dep.id),
                            dep.title,
                            color::status(&dep.status)
                        );
                    }
                }
            }
        }
    }

    if !linked.is_empty() {
        println!("\n{}:", color::label("Items"));
        for item in &linked {
            let blocked_marker = if item.is_blocked_by(&all_items) {
                format!(" {}", color::blocked("[blocked]"))
            } else {
                String::new()
            };
            println!(
                "  {} {} [{}]{}",
                color::id(&item.id),
                item.title,
                color::status(&item.status),
                blocked_marker
            );
        }
    }

    // Footer
    let mut stats = Vec::new();
    stats.push(format!("{closed}/{total} closed"));
    if !blocked.is_empty() {
        stats.push(format!("{} blocked", blocked.len()));
    }
    println!("{}", color::label(&"-".repeat(w)));
    println!("{}", color::label(&stats.join(" · ")));

    Ok(())
}

fn run_rm(args: RmArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;

    crate::auth_gate::enforce(&mut ctx, &Action::ManageMilestone, &args.id)?;

    let ms = milestones::load_milestone(&ctx.root, &args.id)?;

    if !args.force {
        eprint!(
            "Delete milestone {} {}? (y/N): ",
            color::id(&ms.id),
            ms.title
        );
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            println!("Cancelled.");
            return Ok(());
        }
    }

    // Remove milestone references from items
    let log_user = ctx.log_user();
    let all_items = items::load_items(&ctx.root)?;
    for mut item in all_items {
        if item.milestone.as_deref() == Some(&ms.id) {
            item.milestone = None;
            items::touch_for_attribute_change(&mut item, &log_user);
            items::update_item(&ctx.root, &item)?;
            println!("  Unlinked {}", color::id(&item.id));
        }
    }

    milestones::delete_milestone(&ctx.root, &args.id)?;

    let log_user = ctx.log_user();
    joy_core::event_log::log_event_as(
        &ctx.root,
        joy_core::event_log::EventType::MilestoneDeleted,
        &ms.id,
        None,
        &log_user,
    );

    if crate::output::is_json() {
        crate::output::emit(&ms)?;
    } else {
        println!("Deleted {} {}", color::id(&ms.id), ms.title);
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("milestone rm {} {}", ms.id, ms.title),
        &log_user,
    );

    Ok(())
}

fn run_edit(args: EditArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;

    crate::auth_gate::enforce(&mut ctx, &Action::ManageMilestone, &args.id)?;

    let mut ms = milestones::load_milestone(&ctx.root, &args.id)?;
    let mut changed = false;

    if let Some(title) = args.title {
        ms.title = title;
        changed = true;
    }

    if let Some(ref date_str) = args.date {
        if date_str == "none" {
            ms.date = None;
        } else {
            ms.date = Some(
                NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
                    .map_err(|_| anyhow::anyhow!("invalid date format, use YYYY-MM-DD"))?,
            );
        }
        changed = true;
    }

    if args.description.is_some() {
        let current = ms.description.clone().unwrap_or_default();
        if let Some(desc) = crate::editor::text_option(args.description, &current, "description")? {
            ms.description = if desc == "none" { None } else { Some(desc) };
        }
        changed = true;
    }

    if !changed {
        println!("Nothing to change. Use flags like --title, --date, --description.");
        return Ok(());
    }

    milestones::update_milestone(&ctx.root, &ms)?;

    let log_user = ctx.log_user();
    joy_core::event_log::log_event_as(
        &ctx.root,
        joy_core::event_log::EventType::MilestoneUpdated,
        &ms.id,
        None,
        &log_user,
    );

    if crate::output::is_json() {
        crate::output::emit(&ms)?;
    } else {
        println!("Updated {} {}", color::id(&ms.id), ms.title);
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("milestone edit {} {}", ms.id, ms.title),
        &log_user,
    );

    Ok(())
}

fn run_link(args: LinkArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;

    crate::auth_gate::enforce(&mut ctx, &Action::ManageMilestone, &args.item_id)?;

    // Verify milestone exists
    let ms = milestones::load_milestone(&ctx.root, &args.ms_id)?;

    let mut item = items::load_item(&ctx.root, &args.item_id)?;
    let log_user = ctx.log_user();
    let before = item.clone();
    item.milestone = Some(args.ms_id.clone());
    // Linking the milestone the item already has is a no-op: no touch,
    // no history entry, no commit.
    if !items::touch_if_changed(&mut item, &before, &log_user) {
        if crate::output::is_json() {
            return crate::output::emit(&item);
        }
        println!(
            "{} is already linked to {} {}",
            color::id(&item.id),
            color::id(&ms.id),
            ms.title
        );
        return Ok(());
    }
    items::update_item(&ctx.root, &item)?;
    joy_core::event_log::log_event_as(
        &ctx.root,
        joy_core::event_log::EventType::MilestoneLinked,
        &item.id,
        Some(&ms.id),
        &log_user,
    );

    if crate::output::is_json() {
        crate::output::emit(&item)?;
    } else {
        println!(
            "Linked {} to {} {}",
            color::id(&item.id),
            color::id(&ms.id),
            ms.title
        );
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("milestone link {} {}", item.id, ms.id),
        &log_user,
    );

    Ok(())
}

fn run_unlink(args: UnlinkArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;

    crate::auth_gate::enforce(&mut ctx, &Action::ManageMilestone, &args.item_id)?;

    let mut item = items::load_item(&ctx.root, &args.item_id)?;

    match &item.milestone {
        Some(ms_id) => {
            let old_ms_id = ms_id.clone();
            let log_user = ctx.log_user();
            item.milestone = None;
            items::touch_for_attribute_change(&mut item, &log_user);
            items::update_item(&ctx.root, &item)?;
            joy_core::event_log::log_event_as(
                &ctx.root,
                joy_core::event_log::EventType::MilestoneUnlinked,
                &item.id,
                Some(&old_ms_id),
                &log_user,
            );

            if crate::output::is_json() {
                crate::output::emit(&item)?;
            } else {
                println!(
                    "Unlinked {} from {}",
                    color::id(&item.id),
                    color::id(&old_ms_id)
                );
            }

            joy_core::git_ops::auto_git_post_command(
                &ctx.root,
                &format!("milestone unlink {} {}", item.id, old_ms_id),
                &log_user,
            );
        }
        None => {
            println!("{} is not linked to any milestone.", color::id(&item.id));
        }
    }

    Ok(())
}

#[derive(serde::Serialize)]
struct MilestoneListPayload {
    total: usize,
    milestones: Vec<MilestoneListEntry>,
}

#[derive(serde::Serialize)]
struct MilestoneListEntry {
    id: String,
    title: String,
    date: Option<String>,
    total: usize,
    closed: usize,
}

#[derive(serde::Serialize)]
struct MilestoneShowPayload {
    id: String,
    title: String,
    date: Option<String>,
    description: Option<String>,
    total: usize,
    closed: usize,
    items: Vec<joy_core::model::Item>,
}
