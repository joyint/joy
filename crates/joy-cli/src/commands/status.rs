// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use std::io::Write;

use anyhow::Result;
use clap::Args;

use joy_core::guard::Action;
use joy_core::items;
use joy_core::model::item::{Assignee, ItemType, Status};
use joy_core::releases;
use joy_core::store;

use crate::color;

#[derive(Args)]
#[command(after_help = "\
Workflow:
  new -> open -> in-progress -> review -> closed
                   \\                |
                    +-> deferred <--+

  All transitions are allowed by default. Joy warns but does not block;
  tighten individual transitions with gates (see joy tutorial, Mission 9).
  Shortcuts: joy approve (new -> open), joy start (-> in-progress),
  joy stop (in-progress -> open), joy submit (-> review),
  joy rework (review -> in-progress), joy close (-> closed),
  joy reopen, joy defer (-> deferred).

Behavior:
  - Closing an item with open children prints a warning
  - Starting an item with open dependencies prints a warning
  - Custom rules can restrict transitions (see joy tutorial, Mission 9)")]
pub struct StatusArgs {
    /// Item ID (e.g. IT-0001)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_item_id))]
    id: String,

    /// New status: new|open|in-progress|review|closed|deferred
    status: String,

    /// When closing a job: close all scope items without prompting
    #[arg(long)]
    items: bool,

    /// When closing a job: leave the scope items untouched
    #[arg(long, conflicts_with = "items")]
    no_items: bool,

    /// When opening a job: the platform that runs it
    #[arg(long, value_name = "DOMAIN")]
    platform: Option<String>,

    /// Set when invoked via `joy stop`: restricts the transition to
    /// in-progress -> open (the symmetric counterpart of `joy start`).
    #[arg(skip)]
    via_stop: bool,
}

impl StatusArgs {
    pub fn new(id: String, status: String) -> Self {
        Self {
            id,
            status,
            items: false,
            no_items: false,
            platform: None,
            via_stop: false,
        }
    }

    pub fn approve(id: String, platform: Option<String>) -> Self {
        Self {
            platform,
            ..Self::new(id, "open".to_string())
        }
    }

    pub fn stop(id: String) -> Self {
        Self {
            via_stop: true,
            ..Self::new(id, "open".to_string())
        }
    }

    pub fn close(id: String, items: bool, no_items: bool) -> Self {
        Self {
            items,
            no_items,
            ..Self::new(id, "closed".to_string())
        }
    }
}

/// THE check of a status transition, asked by every command that moves an
/// item's status, however it gets there (`joy status`, `joy add
/// --status`, `joy edit --validity` and `--replaced-by`): the guard's
/// status action and its gates, and for a job its own lifecycle rule. A
/// job's level is the one the step gives it (CLI-02 of the review of
/// 2026-12-02).
pub fn enforce_transition(
    ctx: &mut joy_core::context::Context,
    item: &mut joy_core::model::item::Item,
    from: &Status,
    to: &Status,
) -> Result<()> {
    // The whole job lifecycle is governed by the `jobs` capability and
    // its own gate keys, so job items route to a separate guard action.
    let action = if matches!(item.item_type, ItemType::Job) {
        Action::ChangeJobStatus {
            from: from.clone(),
            to: to.clone(),
            assignee: item.assignees.first().map(|a| a.member.clone()),
        }
    } else {
        Action::ChangeStatus {
            from: from.clone(),
            to: to.clone(),
        }
    };
    crate::auth_gate::enforce(ctx, &action, &item.id)?;

    // A job is approved (new -> open) and started (open -> in-progress)
    // only as its assignee can take it for this person: with the jobs
    // capability, at the level the job asks for and at most the one the
    // assignee may run at for them (JI-019D-46, joy-core's rule). The
    // level is the job's own from the approval on.
    if matches!(item.item_type, ItemType::Job) {
        let project = store::load_project(&ctx.root)?;
        item.interaction_level =
            joy_core::auth::grants::job_step(&project, item, from, to, ctx.identity.person().id())
                .map_err(|why| anyhow::anyhow!(why))?;
    }
    Ok(())
}

pub fn run(args: StatusArgs) -> Result<()> {
    let id = args.id.clone();
    // the item goes on to a command behind this one (JOY-02E1-10),
    // unless the person called the change off
    if change(args)? {
        crate::chain::pass_on(&id);
    }
    Ok(())
}

/// The status change itself; false where the person called it off.
/// Closing a job runs it once more for each item of the job's scope.
fn change(args: StatusArgs) -> Result<bool> {
    let mut ctx = crate::crypt_session::load_context()?;

    let new_status: Status = args
        .status
        .parse()
        .map_err(|e: String| anyhow::anyhow!("{}", e))?;

    let mut item = items::load_item(&ctx.root, &args.id)?;
    let old_status = item.status.clone();

    if args.via_stop && !matches!(old_status, Status::InProgress) {
        anyhow::bail!(
            "joy stop moves an in-progress item back to open; {} is {}.\n  Use `joy status {} <STATUS>` for other transitions.",
            item.id,
            old_status,
            item.id
        );
    }

    enforce_transition(&mut ctx, &mut item, &old_status, &new_status)?;

    // Warn when reopening a released item
    if matches!(old_status, Status::Closed | Status::Deferred)
        && !matches!(new_status, Status::Closed | Status::Deferred)
    {
        if let Ok(Some(release_version)) = releases::item_in_release(&ctx.root, &item.id) {
            eprintln!(
                "\nwarning: {} is included in release {}",
                color::id(&item.id),
                release_version
            );
            eprintln!("  |");
            eprintln!("  = note: reopening a released item means the fix was incomplete");
            eprintln!("  = help: consider creating a new bug item instead");
            eprint!("\n  Reopen anyway? [y/N] ");
            std::io::stderr().flush()?;
            let mut input = String::new();
            std::io::stdin().read_line(&mut input)?;
            let trimmed = input.trim();
            if !trimmed.eq_ignore_ascii_case("y") {
                crate::chain::say!("Aborted.");
                return Ok(false);
            }
        }
    }

    // Warn when closing an item that has open children
    if matches!(new_status, Status::Closed) {
        let all_items = items::load_items(&ctx.root)?;
        let open_children: Vec<_> = all_items
            .iter()
            .filter(|i| i.parent.as_deref() == Some(&item.id) && i.is_active())
            .collect();
        if !open_children.is_empty() {
            eprintln!(
                "Warning: {} has {}:",
                color::id(&item.id),
                color::plural(open_children.len(), "open child item")
            );
            for child in &open_children {
                eprintln!(
                    "  {} {} [{}]",
                    color::id(&child.id),
                    child.title,
                    color::status(&child.status)
                );
            }
        }
    }

    // Warn when starting an item with open dependencies
    if matches!(new_status, Status::InProgress) {
        let all_items = items::load_items(&ctx.root)?;
        let open_deps: Vec<_> = all_items
            .iter()
            .filter(|i| item.deps.contains(&i.id) && i.is_active())
            .collect();
        if !open_deps.is_empty() {
            eprintln!(
                "Warning: {} has {} open dependency(ies):",
                color::id(&item.id),
                open_deps.len()
            );
            for dep in &open_deps {
                eprintln!(
                    "  {} {} [{}]",
                    color::id(&dep.id),
                    dep.title,
                    color::status(&dep.status)
                );
            }
        }
    }

    // Auto-assign on start if no assignees
    if matches!(new_status, Status::InProgress) && item.assignees.is_empty() {
        let config = store::load_config();
        if config.workflow.auto_assign {
            item.assignees.push(Assignee {
                member: ctx.identity.member.clone(),
                capabilities: Vec::new(),
            });
            if !crate::output::is_json() {
                eprintln!(
                    "Auto-assigned {} to {}",
                    color::id(&item.id),
                    ctx.identity.member
                );
            }

            // Warn if member lacks item capabilities
            if let Ok(project) = store::load_project(&ctx.root) {
                if let Some(member) = project.member_by_key(ctx.identity.member.id()) {
                    if !matches!(
                        member.capabilities,
                        joy_core::model::project::MemberCapabilities::All
                    ) {
                        if let joy_core::model::project::MemberCapabilities::Specific(ref caps) =
                            member.capabilities
                        {
                            for item_cap in &item.capabilities {
                                if !caps.contains_key(item_cap) {
                                    eprintln!(
                                        "Warning: {} does not have capability '{}'",
                                        ctx.identity.member, item_cap
                                    );
                                }
                            }
                        }
                    }
                }
            }
        } else {
            anyhow::bail!(
                "no assignee on {}. Assign first:\n  joy assign {} <MEMBER>",
                item.id,
                item.id
            );
        }
    }

    let log_user = ctx.log_user();
    let before = item.clone();
    // A decision's validity follows its status (the workflow in joy-core).
    let validity_followed = item.set_status(new_status.clone());
    // A job handed to its AI assignee gets its token here, in the write
    // that hands it over.
    if matches!(item.item_type, ItemType::Job) {
        crate::job_handover::step(
            &ctx.root,
            &ctx.identity,
            &mut item,
            &old_status,
            args.platform.as_deref(),
        )?;
    } else if args.platform.is_some() {
        anyhow::bail!("--platform is only valid for job items");
    }
    // Setting the status it already has is a no-op: no touch, no history
    // entry, no commit, and nothing more to do.
    if !items::touch_if_changed(&mut item, &before, &log_user) {
        if crate::output::is_json() {
            crate::output::emit(&item)?;
            return Ok(true);
        }
        crate::chain::say!(
            "{} is already {}",
            color::id(&item.id),
            color::status(&new_status)
        );
        return Ok(true);
    }
    items::update_item(&ctx.root, &item)?;
    joy_core::event_log::log_event_as(
        &ctx.root,
        joy_core::event_log::EventType::ItemStatusChanged,
        &item.id,
        Some(&format!("{old_status} -> {new_status}")),
        &log_user,
    );
    // Both changed values are said: the validity the status brought with it
    // reads like a status change, one line each.
    joy_core::items::log_followed(
        &ctx.root,
        joy_core::event_log::EventType::ItemUpdated,
        &item.id,
        validity_followed,
        &log_user,
    );

    if !crate::output::is_json() {
        crate::chain::say!(
            "{} {} -> {}",
            color::id(&item.id),
            color::status(&old_status),
            color::status(&new_status)
        );
        if let Some((was, now)) = validity_followed {
            crate::chain::say!(
                "{} {} -> {}",
                color::id(&item.id),
                color::validity(&was),
                color::validity(&now)
            );
        }
    }

    if args.via_stop && matches!(item.item_type, ItemType::Job) {
        eprintln!(
            "note: a running execution is aborted by the platform watcher; the activity is recorded with its partial cost"
        );
    }

    // Closing a job offers to close its scope items too: the job being
    // done usually means the work items it covered are done. Each close
    // runs through the normal status change so guards apply per item.
    if matches!(new_status, Status::Closed)
        && matches!(item.item_type, ItemType::Job)
        && !args.no_items
    {
        use std::io::IsTerminal;
        let scope: Vec<String> = item
            .job
            .as_ref()
            .map(|j| j.scope.clone())
            .unwrap_or_default();
        let interactive = std::io::stdin().is_terminal();
        for scope_id in &scope {
            let Ok(scope_item) = items::load_item(&ctx.root, scope_id) else {
                continue;
            };
            if !scope_item.is_active() {
                continue;
            }
            let accepted = if args.items {
                true
            } else if interactive {
                eprint!("Close {} \"{}\"? [y/N] ", scope_item.id, scope_item.title);
                std::io::stderr().flush()?;
                let mut input = String::new();
                std::io::stdin().read_line(&mut input)?;
                input.trim().eq_ignore_ascii_case("y")
            } else {
                // Non-interactive default: leave the scope item open.
                false
            };
            if accepted {
                if let Err(e) = change(StatusArgs::new(scope_item.id.clone(), "closed".to_string()))
                {
                    eprintln!("error: could not close {}: {e}", scope_item.id);
                }
            }
        }
    }

    if crate::output::is_json() {
        crate::output::emit(StatusPayload {
            id: item.id.clone(),
            from: format!("{old_status}"),
            to: format!("{new_status}"),
        })?;
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("status {} {old_status} -> {new_status}", item.id),
        &log_user,
    );

    Ok(true)
}

#[derive(serde::Serialize)]
struct StatusPayload {
    id: String,
    from: String,
    to: String,
}
