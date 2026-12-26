// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use anyhow::Result;
use chrono::{DateTime, Local, Utc};
use clap::{Args, Subcommand};

use joy_core::event_log;
use joy_core::store;

use crate::color;

#[derive(Args)]
#[command(
    args_conflicts_with_subcommands = true,
    after_help = "\
Shows the event log from .joy/logs/. Every checkout writes a file of its
own per branch and UTC day; joy log flush folds the closed days into one
file per day. Events are recorded automatically by all joy commands.
The files hold UTC; timestamps are displayed in your local timezone.

Examples:
  joy log                     Show last 20 events
  joy log PROJ-0001           Events of one item (short or full ID)
  joy log --limit 50          Show last 50 events
  joy log --since 7d          Show events from last 7 days"
)]
pub struct LogArgs {
    #[command(subcommand)]
    command: Option<LogCommand>,

    /// Item ID to filter by (short or full form), like joy show
    item: Option<String>,

    /// Show changes since duration (e.g. 7d, 2w, 30d)
    #[arg(long)]
    since: Option<String>,

    /// Maximum number of entries to show
    #[arg(long, default_value = "20")]
    limit: usize,

    /// Show all entries (no limit)
    #[arg(short, long)]
    all: bool,
}

#[derive(Subcommand)]
enum LogCommand {
    /// Fold the closed UTC days into one file per day
    Flush,
    /// Check the checksums and links of the log files
    Verify,
}

/// Parse a duration shorthand like "7d", "2w" into a YYYY-MM-DD date string.
fn parse_since(s: &str) -> Result<String> {
    // A duration, the last days: digits and d or w, no sign (a sign makes
    // it a point, which `--since` does not take).
    let days = joy_core::when::parse_offset(s)
        .filter(|_| !s.trim().starts_with(['+', '-']))
        .ok_or_else(|| anyhow::anyhow!("invalid duration format: {s} (use e.g. 7d, 2w)"))?;
    let since_date = Utc::now() - chrono::Duration::days(days);
    Ok(since_date.format("%Y-%m-%d").to_string())
}

/// Convert a UTC ISO 8601 timestamp to local timezone display format.
fn format_local_time(utc_str: &str) -> String {
    if let Ok(utc_dt) = utc_str.parse::<DateTime<Utc>>() {
        let local_dt: DateTime<Local> = utc_dt.into();
        local_dt.format("%Y-%m-%d %H:%M:%S%.3f (%Z)").to_string()
    } else {
        utc_str.to_string()
    }
}

pub fn run(args: LogArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;
    match args.command {
        Some(LogCommand::Flush) => return flush(&root),
        Some(LogCommand::Verify) => return verify(&root),
        None => {}
    }

    let since = args.since.as_deref().map(parse_since).transpose()?;

    let effective_limit = if args.all { usize::MAX } else { args.limit };
    // Request one extra to detect if there are more entries
    let fetch_limit = effective_limit.saturating_add(1);
    let mut entries =
        event_log::read_events(&root, since.as_deref(), args.item.as_deref(), fetch_limit)?;

    let has_more = !args.all && entries.len() > effective_limit;
    if has_more {
        entries.truncate(effective_limit);
    }

    // Resolve any member-id details (e.g. the assignee recorded on item.assigned)
    // for display, in both the terminal and --json. Only the opaque-id shape is
    // touched, so comment text, statuses and other details stay verbatim. The
    // event actor (entry.user) resolves on its own via MemberRef.
    for entry in &mut entries {
        if let Some(d) = &entry.details {
            if joy_core::member_id::is_opaque_member_id(d) {
                entry.details = Some(joy_core::member_ref::resolve_str(d));
            }
        }
    }

    if crate::output::is_json() {
        return crate::output::emit(LogPayload {
            total: entries.len(),
            has_more,
            events: entries,
        });
    }

    if entries.is_empty() {
        println!("No events found.");
        return Ok(());
    }

    let display_entries = &entries;

    for entry in display_entries {
        let local_time = format_local_time(&entry.timestamp);
        let details_str = entry
            .details
            .as_ref()
            .map(|d| format!(" - \"{d}\""))
            .unwrap_or_default();

        println!(
            "{} - {} - {}{} [{}]",
            color::label(&local_time),
            color::id(&entry.target),
            color::label(&entry.event_type),
            details_str,
            color::user(&entry.user),
        );
    }

    if has_more {
        println!(
            "{}",
            color::label("(more entries available, use --all or --limit)")
        );
    }

    if let Some(tip) = flush_tip(&root) {
        println!("{}", color::inactive(&tip));
    }

    Ok(())
}

/// One line when open log files of days more than a month back lie
/// around. Flushing on the main branch gives the fewest files: a flush
/// on a branch sees only that branch's files, and the rest of the day
/// arrives later as one more file (nothing is lost or doubled, the files
/// are only more).
fn flush_tip(root: &std::path::Path) -> Option<String> {
    let cutoff = (Utc::now() - chrono::Duration::days(30))
        .format("%Y-%m-%d")
        .to_string();
    let days = event_log::files::open_days_before(root, &cutoff).ok()?;
    (days > 0).then(|| {
        format!(
            "Tip: {days} old days are not flushed; run `joy log flush`, best on the main branch."
        )
    })
}

/// `joy log flush`: the closed UTC days, each into one file.
fn flush(root: &std::path::Path) -> Result<()> {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let report = event_log::files::flush(root, &today)?;
    if crate::output::is_json() {
        #[derive(serde::Serialize)]
        struct Flushed {
            file: String,
            events: usize,
            replaced: usize,
        }
        let flushed: Vec<Flushed> = report
            .flushed
            .into_iter()
            .map(|(file, events, replaced)| Flushed {
                file,
                events,
                replaced,
            })
            .collect();
        return crate::output::emit(serde_json::json!({ "flushed": flushed }));
    }
    if report.flushed.is_empty() {
        println!("Nothing to flush: no closed day has open files.");
        return Ok(());
    }
    for (file, events, replaced) in &report.flushed {
        println!(
            "{}{} {} events from {} files",
            color::check_mark(),
            color::id(file),
            events,
            replaced
        );
    }
    Ok(())
}

/// `joy log verify`: what the files themselves can prove.
fn verify(root: &std::path::Path) -> Result<()> {
    let problems = event_log::files::verify(root)?;
    if crate::output::is_json() {
        let list: Vec<serde_json::Value> = problems
            .iter()
            .map(|p| serde_json::json!({ "file": p.file, "problem": p.what }))
            .collect();
        crate::output::emit(serde_json::json!({ "ok": problems.is_empty(), "problems": list }))?;
    } else if problems.is_empty() {
        println!("{}The log files are consistent.", color::check_mark());
    } else {
        for p in &problems {
            println!("{}{}: {}", color::cross_mark(), color::id(&p.file), p.what);
        }
    }
    if !problems.is_empty() {
        anyhow::bail!("{} problems in the log files", problems.len());
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct LogPayload {
    total: usize,
    has_more: bool,
    events: Vec<joy_core::event_log::LogEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_since_days() {
        let result = parse_since("7d").unwrap();
        assert_eq!(result.len(), 10); // YYYY-MM-DD
    }

    #[test]
    fn parse_since_weeks() {
        let result = parse_since("2w").unwrap();
        assert_eq!(result.len(), 10);
    }

    #[test]
    fn parse_since_invalid() {
        assert!(parse_since("abc").is_err());
        assert!(parse_since("7x").is_err());
    }

    #[test]
    fn format_local_time_valid() {
        let result = format_local_time("2026-03-11T16:14:32.320Z");
        assert!(result.contains("2026-03-11"));
        assert!(result.contains("32.320"));
    }

    #[test]
    fn format_local_time_invalid() {
        let result = format_local_time("not-a-date");
        assert_eq!(result, "not-a-date");
    }
}
