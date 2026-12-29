// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use anyhow::Result;
use clap::Args;

use joy_core::guard::Action;
use joy_core::items;
use joy_core::model::item::{
    Capability, Item, ItemType, JobBudget, JobFeedback, JobSpec, Priority, Validity,
};

#[derive(Args)]
pub struct EditArgs {
    /// Item ID (e.g. IT-0001); left out, it is read from the command in front (`joy add ... | joy edit ...`)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_item_id))]
    id: Option<String>,

    /// New title
    #[arg(short, long)]
    title: Option<String>,

    /// Change item type: epic|story|task|bug|rework|decision|idea
    #[arg(short = 'T', long = "type")]
    item_type: Option<String>,

    /// Priority: low|medium|high|critical|extreme
    #[arg(short, long)]
    priority: Option<String>,

    /// Set parent item ID (use "none" to remove)
    #[arg(long)]
    parent: Option<String>,

    /// Effort (1-7, use "none" to remove)
    #[arg(short, long)]
    effort: Option<String>,

    /// New description; without a value the editor opens on the current one
    #[arg(short, long, num_args = 0..=1)]
    description: Option<Option<String>>,

    /// Set milestone (use "none" to remove)
    #[arg(short = 'm', long)]
    milestone: Option<String>,

    /// Earliest start (date, time or word like +3d, use "none" to remove)
    #[arg(long)]
    from: Option<String>,

    /// End (date, time or word like +3d, use "none" to remove)
    #[arg(long)]
    until: Option<String>,

    /// Tags (comma-separated, replaces existing)
    #[arg(long)]
    tags: Option<String>,

    /// Dependencies (CSV; replaces existing)
    #[arg(long)]
    deps: Option<String>,

    /// Set assignee ("none" clears all)
    #[arg(short = 'A', long)]
    assignee: Option<String>,

    /// Set version tag (use "none" to remove)
    #[arg(short = 'v', long)]
    version: Option<String>,

    /// Decision validity (use "none" to remove)
    ///
    /// One of proposed|accepted|rejected|replaced|retired.
    #[arg(long)]
    validity: Option<String>,

    /// Item that replaces this one (use "none" to remove)
    ///
    /// Implies validity=replaced.
    #[arg(long = "replaced-by")]
    replaced_by: Option<String>,

    /// Capabilities (CSV; replaces existing)
    #[arg(short = 'c', long)]
    capabilities: Option<String>,

    /// Job scope (CSV replaces; +ID/-ID entries add/remove)
    #[arg(long, allow_hyphen_values = true)]
    scope: Option<String>,

    /// Job budget: maximum cost as a decimal, e.g. 12.50
    #[arg(long = "max-cost")]
    max_cost: Option<String>,

    /// Job budget: maximum model tokens
    #[arg(long = "max-tokens")]
    max_tokens: Option<u64>,

    /// Job dialog state: awaited|received (use "none" to remove)
    #[arg(long)]
    feedback: Option<String>,

    /// Job level: proposing or autonomous.
    #[arg(long, value_name = "LEVEL")]
    level: Option<String>,
}

pub fn run(args: EditArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;

    let id = crate::chain::item_id(args.id, &["edit"]);
    let mut item = items::load_item(&ctx.root, &id)?;
    let before = item.clone();
    let mut changed = false;

    if let Some(title) = args.title {
        item.title = title;
        changed = true;
    }

    if let Some(ref t) = args.item_type {
        item.item_type = t
            .parse::<ItemType>()
            .map_err(|e: String| anyhow::anyhow!("{}", e))?;
        changed = true;
    }

    if let Some(ref p) = args.priority {
        item.priority = p
            .parse::<Priority>()
            .map_err(|e: String| anyhow::anyhow!("{}", e))?;
        changed = true;
    }

    if let Some(ref effort_str) = args.effort {
        item.effort = crate::effort::parse_effort(effort_str)?;
        changed = true;
    }

    if let Some(ref parent) = args.parent {
        if parent == "none" {
            item.parent = None;
        } else {
            match items::load_item(&ctx.root, parent) {
                Ok(parent_item) => {
                    if !parent_item.is_active() {
                        eprintln!("Warning: parent {} is {}.", parent, parent_item.status);
                    }
                }
                Err(_) => {
                    if parent.contains("-MS-") {
                        anyhow::bail!("{} is a milestone, not an item. Use `joy milestone link {} {}` instead.", parent, item.id, parent);
                    }
                    anyhow::bail!("parent {} is not a valid item ID.", parent);
                }
            }
            item.parent = Some(parent.clone());
        }
        changed = true;
    }

    if args.description.is_some() {
        let current = item.description.clone().unwrap_or_default();
        if let Some(desc) = crate::editor::text_option(args.description, &current, "description")? {
            item.description = Some(desc);
        }
        changed = true;
    }

    if let Some(ref ms) = args.milestone {
        item.milestone = if ms == "none" { None } else { Some(ms.clone()) };
        changed = true;
    }

    if args.from.is_some() || args.until.is_some() {
        // Saying a date lifts the project's format: a project of an older
        // joy is offered its update first.
        crate::migrations::needed_for(&ctx.root, "A start or an end on an item")?;
    }
    if let Some(ref when) = args.from {
        item.from = parse_when(when, "--from")?;
        changed = true;
    }
    if let Some(ref when) = args.until {
        item.until = parse_when(when, "--until")?;
        changed = true;
    }

    if let Some(ref tags) = args.tags {
        item.tags = if tags.is_empty() {
            Vec::new()
        } else {
            tags.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        changed = true;
    }

    if let Some(ref deps) = args.deps {
        if deps.is_empty() {
            item.deps = Vec::new();
        } else {
            let new_deps: Vec<String> = deps.split(',').map(|s| s.trim().to_string()).collect();
            for dep_id in &new_deps {
                if let Some(cycle) = items::detect_cycle(&ctx.root, &item.id, dep_id)? {
                    anyhow::bail!("circular dependency: {}", cycle.join(" -> "));
                }
            }
            item.deps = new_deps;
        }
        changed = true;
    }

    if let Some(ref version) = args.version {
        item.version = if version == "none" {
            None
        } else {
            Some(version.clone())
        };
        changed = true;
    }

    // A decision's status follows its validity (the workflow in joy-core).
    let mut status_followed: Option<(
        joy_core::model::item::Status,
        joy_core::model::item::Status,
    )> = None;
    if let Some(ref validity) = args.validity {
        let to = if validity == "none" {
            None
        } else {
            Some(
                validity
                    .parse::<Validity>()
                    .map_err(|e: String| anyhow::anyhow!("{}", e))?,
            )
        };
        status_followed = item.set_validity(to);
        changed = true;
    }

    if let Some(ref replaced) = args.replaced_by {
        if replaced == "none" {
            item.replaced_by = None;
        } else {
            if replaced == &item.id {
                anyhow::bail!("an item cannot be replaced by itself.");
            }
            if items::load_item(&ctx.root, replaced).is_err() {
                anyhow::bail!("replaced_by {} is not a valid item ID.", replaced);
            }
            item.replaced_by = Some(replaced.clone());
            // A successor implies this item is no longer the current one.
            status_followed = item
                .set_validity(Some(Validity::Replaced))
                .or(status_followed);
        }
        changed = true;
    }

    if let Some(ref caps) = args.capabilities {
        if caps.is_empty() {
            item.capabilities = Vec::new();
        } else {
            item.capabilities = caps
                .split(',')
                .map(|s| {
                    s.trim()
                        .parse::<Capability>()
                        .map_err(|e| anyhow::anyhow!("{}", e))
                })
                .collect::<Result<Vec<_>>>()?;
        }
        changed = true;
    }

    let job_flags = args.scope.is_some()
        || args.max_cost.is_some()
        || args.max_tokens.is_some()
        || args.feedback.is_some()
        || args.level.is_some();
    if job_flags && !matches!(item.item_type, ItemType::Job) {
        anyhow::bail!(
            "--scope, --max-cost, --max-tokens, --feedback and --level are only valid for job items"
        );
    }

    // The level of a job, changed by a person: also after its approval,
    // which is how a job that proposed goes on to do the work.
    if let Some(ref level) = args.level {
        let level = level
            .trim()
            .parse()
            .map_err(|e: String| anyhow::anyhow!("{}", e))?;
        let project = joy_core::store::load_project(&ctx.root)?;
        let granted = joy_core::auth::grants::job_level_change(
            &project,
            &item,
            level,
            ctx.identity.person().id(),
        )
        .map_err(|why| anyhow::anyhow!(why))?;
        if item.interaction_level != Some(granted) {
            item.interaction_level = Some(granted);
            changed = true;
        }
    }

    if let Some(ref spec) = args.scope {
        let current = item
            .job
            .as_ref()
            .map(|j| j.scope.clone())
            .unwrap_or_default();
        let scope = items::apply_scope_spec(&ctx.root, &current, spec)?;
        item.job.get_or_insert_with(empty_job_spec).scope = scope;
        changed = true;
    }

    if let Some(ref cost) = args.max_cost {
        let cents =
            parse_decimal_cents(cost).map_err(|e| anyhow::anyhow!("invalid --max-cost: {}", e))?;
        job_budget(&mut item).max_cents = Some(cents);
        changed = true;
    }

    if let Some(tokens) = args.max_tokens {
        job_budget(&mut item).max_tokens = Some(tokens);
        changed = true;
    }

    if let Some(ref feedback) = args.feedback {
        if feedback == "none" {
            // Closing a dialog on a job without a spec is a no-op; do
            // not materialize an empty spec just to hold a None.
            if let Some(job) = item.job.as_mut() {
                job.feedback = None;
            }
        } else {
            let parsed = feedback
                .parse::<JobFeedback>()
                .map_err(|e: String| anyhow::anyhow!("{}", e))?;
            item.job.get_or_insert_with(empty_job_spec).feedback = Some(parsed);
            // The answer to the AI's question hands the job back to it,
            // with a fresh token.
            let stands = item.status.clone();
            crate::job_handover::step(&ctx.root, &ctx.identity, &mut item, &stands, None)?;
        }
        changed = true;
    }

    if let Some(ref assignee) = args.assignee {
        if assignee == "none" {
            item.assignees.clear();
        } else {
            // Simple single-assignee via edit: replaces all assignees
            item.assignees = vec![joy_core::model::item::Assignee {
                member: assignee.clone().into(),
                capabilities: Vec::new(),
            }];
        }
        changed = true;
    }

    if !changed {
        if crate::output::is_json() {
            return crate::output::emit(&item);
        }
        crate::chain::say!("Nothing to change. Use flags like --title, --priority, --parent, etc.");
        return Ok(());
    }

    // Guard check: AssignItem if assignee changed, UpdateItem otherwise
    let action = if args.assignee.is_some() {
        Action::AssignItem
    } else {
        Action::UpdateItem
    };
    crate::auth_gate::enforce(&mut ctx, &action, &item.id)?;
    // Making an item a job is creating one (JOY-0300-09)
    if before.item_type != item.item_type {
        crate::auth_gate::enforce(&mut ctx, &Action::create(&item.item_type), &item.id)?;
    }
    // A status the validity pulled along is a status change like any
    // other: the same check as `joy status` (CLI-02)
    if let Some((from, to)) = &status_followed {
        crate::commands::status::enforce_transition(&mut ctx, &mut item, from, to)?;
    }

    let log_user = ctx.log_user();
    // Flags that replay the current values are a no-op: nothing to
    // write, no history entry, no last-editor swap, no commit.
    if !items::touch_if_changed(&mut item, &before, &log_user) {
        if crate::output::is_json() {
            return crate::output::emit(&item);
        }
        crate::chain::say!("No effective change to {} {}", item.id, item.title);
        crate::chain::pass_on(&item.id);
        return Ok(());
    }
    items::update_item(&ctx.root, &item)?;
    joy_core::event_log::log_event_as(
        &ctx.root,
        joy_core::event_log::EventType::ItemUpdated,
        &item.id,
        None,
        &log_user,
    );
    // Both changed values are said: the status the validity brought with it
    // reads like a status change.
    joy_core::items::log_followed(
        &ctx.root,
        joy_core::event_log::EventType::ItemStatusChanged,
        &item.id,
        status_followed.clone(),
        &log_user,
    );

    if crate::output::is_json() {
        crate::output::emit(&item)?;
    } else {
        crate::chain::say!("Updated {} {}", item.id, item.title);
        if let Some((was, now)) = &status_followed {
            crate::chain::say!(
                "{} {} -> {}",
                crate::color::id(&item.id),
                crate::color::status(was),
                crate::color::status(now)
            );
        }
    }

    joy_core::git_ops::auto_git_post_command(
        &ctx.root,
        &format!("edit {} {}", item.id, item.title),
        &log_user,
    );

    // the item goes on to a command behind this one (JOY-02E1-10)
    crate::chain::pass_on(&item.id);
    Ok(())
}

fn empty_job_spec() -> JobSpec {
    JobSpec {
        scope: Vec::new(),
        budget: None,
        feedback: None,
        activity: Vec::new(),
        base_branch: None,
        result_branch: None,
        runs_on: None,
        token: None,
    }
}

fn job_budget(item: &mut Item) -> &mut JobBudget {
    item.job
        .get_or_insert_with(empty_job_spec)
        .budget
        .get_or_insert_with(|| JobBudget {
            max_cents: None,
            currency: "EUR".to_string(),
            max_tokens: None,
        })
}

/// Parse a decimal money amount ("12", "12.5", "12.50") into cents.
fn parse_decimal_cents(s: &str) -> Result<u64> {
    let err = || anyhow::anyhow!("'{}' is not a decimal amount like 12.50", s);
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty()
        || frac.len() > 2
        || !whole.chars().all(|c| c.is_ascii_digit())
        || !frac.chars().all(|c| c.is_ascii_digit())
    {
        return Err(err());
    }
    let whole: u64 = whole.parse().map_err(|_| err())?;
    let frac_cents = match frac.len() {
        0 => 0,
        1 => frac.parse::<u64>().map_err(|_| err())? * 10,
        _ => frac.parse::<u64>().map_err(|_| err())?,
    };
    Ok(whole * 100 + frac_cents)
}

/// A day or a moment, in the words the reader knows, or `none` to take
/// it away. A day stays a day; only a given time makes a moment
/// (JOY-02E9-C5).
fn parse_when(s: &str, flag: &str) -> Result<Option<joy_core::when::When>> {
    if s == "none" {
        return Ok(None);
    }
    joy_core::when::read(s)
        .map(Some)
        .map_err(|e| anyhow::anyhow!("invalid {flag}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::parse_decimal_cents;

    #[test]
    fn decimal_cents_accepts_common_forms() {
        assert_eq!(parse_decimal_cents("12").unwrap(), 1200);
        assert_eq!(parse_decimal_cents("12.5").unwrap(), 1250);
        assert_eq!(parse_decimal_cents("12.50").unwrap(), 1250);
        assert_eq!(parse_decimal_cents("0.07").unwrap(), 7);
    }

    #[test]
    fn decimal_cents_rejects_garbage() {
        assert!(parse_decimal_cents("").is_err());
        assert!(parse_decimal_cents(".50").is_err());
        assert!(parse_decimal_cents("12.505").is_err());
        assert!(parse_decimal_cents("-3").is_err());
        assert!(parse_decimal_cents("12,50").is_err());
    }
}
