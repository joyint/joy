// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use std::io::Write;

use anyhow::Result;
use chrono::Utc;

use joy_core::event_log;
use joy_core::guard::Action;
use joy_core::items;
use joy_core::model::item::{self, ItemType};
use joy_core::model::release::{Contributor, Release, ReleaseItem, ReleaseItems};
use joy_core::releases;
use joy_core::store;
use joy_core::vcs::{self, Vcs};
use joy_core::version_bump;

use crate::color;
use crate::forge;

#[derive(clap::Args)]
pub struct ReleaseArgs {
    #[command(subcommand)]
    command: ReleaseCommand,
}

#[derive(clap::Subcommand)]
enum ReleaseCommand {
    /// Step 1: patch version numbers in configured files
    Bump(BumpArgs),
    /// Step 2: write release record, commit, tag (local only)
    Record(RecordArgs),
    /// Step 3: push commits + tag, create forge release
    Publish(PublishArgs),
    /// Show a release or preview the next one
    Show(ShowArgs),
    /// List all releases
    Ls,
}

#[derive(clap::Args)]
struct BumpArgs {
    /// Version bump: patch (default), minor, major, or an explicit X.Y.Z
    bump: Option<String>,

    /// Prerelease identifier (e.g. alpha, beta, rc1)
    #[arg(value_name = "PRERELEASE")]
    prerelease: Option<String>,

    /// Optional prerelease identifier (alias for second positional argument)
    #[arg(long = "pre", long = "prerelease")]
    pre_flag: Option<String>,

    /// Use the version currently written in the configured files as
    /// the baseline, instead of the latest release / git tag. Useful
    /// when a scaffolded template was published with a non-default
    /// version (e.g. Next.js projects start at 0.1.0) or when an
    /// out-of-band `npm version` ran. All files must agree.
    #[arg(long)]
    adopt: bool,
}

#[derive(clap::Args)]
struct RecordArgs {
    /// Version bump: patch (default), minor, major, or an explicit X.Y.Z.
    /// Must match what was used for `joy release bump`.
    bump: Option<String>,

    /// Prerelease identifier (e.g. alpha, beta, rc1)
    #[arg(value_name = "PRERELEASE")]
    prerelease: Option<String>,

    /// Optional prerelease identifier (alias for second positional argument)
    #[arg(long = "pre", long = "prerelease")]
    pre_flag: Option<String>,

    /// Release title
    #[arg(long)]
    title: Option<String>,

    /// Release description
    #[arg(long)]
    description: Option<String>,

    /// Record without asking; the release is still shown
    #[arg(short, long)]
    force: bool,
}

#[derive(clap::Args)]
struct PublishArgs {
    /// Version to publish. Defaults to the current tag on HEAD.
    version: Option<String>,

    /// Override the forge for this publish. Highest precedence:
    /// takes priority over `forge:` in project.yaml and over
    /// auto-detection. Use `none` to push the tag without creating
    /// a forge release.
    #[arg(long)]
    forge: Option<String>,
}

#[derive(clap::Args)]
struct ShowArgs {
    /// Version to show (omit for next-release preview)
    version: Option<String>,

    /// Output as Markdown (for git tags and GitHub Releases)
    #[arg(long)]
    markdown: bool,
}

pub fn run(args: ReleaseArgs) -> Result<()> {
    match args.command {
        ReleaseCommand::Bump(args) => bump(args),
        ReleaseCommand::Record(args) => record(args),
        ReleaseCommand::Publish(args) => publish(args),
        ReleaseCommand::Show(args) => show(args),
        ReleaseCommand::Ls => ls(),
    }
}

/// joy_core::releases::resolve_version with the tag fallback this CLI
/// has always had (`git describe --tags --abbrev=0 --match v*`, on
/// libgit2 since the rule) and its errors mapped onto anyhow (same Display
/// output as before the move).
fn resolve_version(
    root: &std::path::Path,
    arg: Option<&str>,
    prerelease: Option<&str>,
    baseline_override: Option<String>,
) -> Result<(String, String)> {
    releases::resolve_version(root, arg, prerelease, baseline_override, || {
        joy_core::vcs::default_vcs()
            .latest_version_tag(root)
            .ok()
            .flatten()
    })
    .map_err(|e| match e {
        releases::ResolveVersionError::Store(e) => anyhow::Error::new(e),
        releases::ResolveVersionError::InvalidBump(msg) => anyhow::anyhow!("{msg}"),
    })
}

fn bump(args: BumpArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;
    crate::auth_gate::enforce(&mut ctx, &Action::CreateRelease, "release")?;

    let version_files = read_version_files(&ctx.root);
    let pre = args.prerelease.as_deref().or(args.pre_flag.as_deref());
    if version_files.is_empty() {
        let (_, next) = resolve_version(&ctx.root, args.bump.as_deref(), pre, None)?;
        println!("No release.version-files configured in project.yaml -- nothing to patch.");
        println!("Next version will be {next}.");
        return Ok(());
    }

    let baseline_override = if args.adopt {
        let baseline = releases::adopt_baseline(&ctx.root, &version_files)
            .map_err(|msg| anyhow::anyhow!("{msg}"))?;
        Some(baseline)
    } else {
        None
    };

    let (current, next) = resolve_version(&ctx.root, args.bump.as_deref(), pre, baseline_override)?;
    let current_semver = current.strip_prefix('v').unwrap_or(&current);
    let next_semver = next.strip_prefix('v').unwrap_or(&next);

    let results = version_bump::bump_all(&ctx.root, &version_files, current_semver, next_semver)?;

    println!("{} -> {}", color::label(&current), color::id(&next));
    let total: usize = results.iter().map(|r| r.replacements).sum();

    if total == 0 {
        return Err(version_mismatch_error(&ctx.root, &results, current_semver));
    }

    for r in &results {
        let rel = r.path.strip_prefix(&ctx.root).unwrap_or(&r.path);
        let marker = if r.replacements == 0 { "!" } else { " " };
        println!(
            "  {marker} {} ({} replacement{})",
            rel.display(),
            r.replacements,
            if r.replacements == 1 { "" } else { "s" }
        );
    }
    let record_cmd = match (&args.bump, pre) {
        (Some(b), Some(p)) => format!("joy release record {b} {p}"),
        (Some(b), None) => format!("joy release record {b}"),
        (None, Some(p)) => format!("joy release record patch {p}"),
        (None, None) => "joy release record".to_string(),
    };
    println!("\nNext: run lockfile refresh if needed, then `{record_cmd}`.");
    Ok(())
}

/// joy_core::releases::version_mismatch, split the CLI way: the
/// per-file diagnostic goes to stdout (framed by blank lines) above the
/// Error: line, the summary becomes the error.
fn version_mismatch_error(
    root: &std::path::Path,
    results: &[version_bump::BumpResult],
    expected: &str,
) -> anyhow::Error {
    let vm = releases::version_mismatch(root, results, expected);
    print!("\n{}", vm.file_diagnostics);
    println!();
    anyhow::anyhow!("{}", vm.summary)
}

fn record(args: RecordArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;
    crate::auth_gate::enforce(&mut ctx, &Action::CreateRelease, "release")?;

    let project = store::load_project(&ctx.root)?;
    let acronym = project.acronym.as_deref().unwrap_or("JOY");

    let pre = args.prerelease.as_deref().or(args.pre_flag.as_deref());
    let (previous, version) = resolve_version(&ctx.root, args.bump.as_deref(), pre, None)?;
    let previous_opt = if previous == "v0.0.0" {
        None
    } else {
        Some(previous)
    };

    if releases::load_release(&ctx.root, acronym, &version).is_ok() {
        anyhow::bail!("Release {} already exists", version);
    }

    let cutoff = event_log::release_cutoff_timestamp(&ctx.root, &version)?;
    let closed_ids = event_log::closed_item_ids_since(&ctx.root, cutoff.as_deref())?;
    let is_empty_release = closed_ids.is_empty();

    let all_items = items::load_items(&ctx.root)?;
    let mut release_items = ReleaseItems::default();
    for id in &closed_ids {
        let item = match all_items.iter().find(|i| &i.id == id) {
            Some(i) => i,
            None => continue,
        };
        let ri = ReleaseItem {
            id: item.id.clone(),
            title: item.title.clone(),
        };
        match item.item_type {
            ItemType::Epic => release_items.epics.push(ri),
            ItemType::Story => release_items.stories.push(ri),
            ItemType::Task => release_items.tasks.push(ri),
            ItemType::Bug => release_items.bugs.push(ri),
            ItemType::Rework => release_items.reworks.push(ri),
            ItemType::Decision => release_items.decisions.push(ri),
            ItemType::Idea => release_items.ideas.push(ri),
            // Jobs are assignments, not product work; they never appear
            // in release notes (and live outside .joy/items/ anyway).
            ItemType::Job => {}
        }
    }

    let actors = event_log::actors_for_items(&ctx.root, &closed_ids)?;
    let contributors: Vec<Contributor> = actors
        .into_iter()
        .map(|a| Contributor {
            id: a.id.into(),
            events: a.events,
            items: a.items,
        })
        .collect();

    let release = Release {
        version: version.clone(),
        title: args.title,
        description: args.description,
        date: Utc::now().date_naive(),
        previous: previous_opt,
        contributors,
        items: release_items,
    };

    print_release(&release);

    if is_empty_release {
        // No items closed since the previous release. We still record an
        // empty .yaml so that `joy release publish` (and downstream
        // release-all) is idempotent across submodules with nothing
        // closed; otherwise the absent record breaks the publish step
        // (JOY-0163-95).
        println!(
            "\nNo items closed since the previous release; recording empty release {version}."
        );
    } else if !args.force {
        print!("\nRecord release {}? [y/N] ", version);
        std::io::stdout().flush()?;
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            println!("Aborted.");
            return Ok(());
        }
    }

    releases::save_release(&ctx.root, acronym, &release)?;
    println!(
        "Release saved to .joy/releases/{}-{}.yaml",
        acronym, version
    );

    let log_user = ctx.log_user();
    event_log::log_event_as(
        &ctx.root,
        event_log::EventType::ReleaseCreated,
        &version,
        None,
        &log_user,
    );

    // Git: stage + commit + local tag. No push, no forge call.
    //
    // Only what joy wrote: its own directory and the version
    // files `joy release bump` patched. This used to be `git add -A`
    // followed by a commit of the whole index, so a half finished
    // `git add -p` of the person's went up inside a "bump to vX"
    // commit; after the git2 only move no pre-commit hook stands in
    // the way of that either.
    let message = format!("bump to {version} [no-item]");
    // A person ran this command, so the item rule REFUSES here rather
    // than warning. Two things about that are worth saying
    // plainly, because the acceptance leans on them.
    // This is the ONLY refusing call site in the product, and the
    // message it validates is joy's own and carries the `[no-item]`
    // bypass the rule names, so it cannot fire as the message stands:
    // the guard is here so a later change to that constant cannot
    // write an unreferenced commit, and
    // `crates/joy-core/tests/components/commit_msg_rule.rs` pins that it would. And no
    // joy command takes a commit message from a person, so on a machine
    // without git this half has nothing else to refuse; a
    // person's own `git commit` is refused by the installed hook, which
    // `tests/end-to-end/rust/joy/hooks_chain.rs` drives end to end.
    joy_core::commit_msg::validate(&message, acronym).map_err(|e| anyhow::anyhow!("{e}"))?;
    let paths = joy_owned_paths(&ctx.root);
    let specs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let git = vcs::default_vcs();
    git.add(&ctx.root, &specs)?;
    let (author, email) = joy_core::identity::acting_signature(&ctx.root)?;
    if joy_core::vcs::forge::commit_index_paths(&ctx.root, &paths, &message, &author, &email)?
        .is_none()
    {
        println!("Nothing of joy's changed since the last commit; no release commit written.");
    } else if !joy_core::vcs::forge::changes_outside(&ctx.root, &paths).is_empty() {
        // Said once, because it is a real change from `git add -A`:
        // what the person had lying around is still lying around. Said
        // only when something of theirs really was skipped, which is a
        // tracked change outside joy's own paths - not `is_clean`,
        // which counts untracked files and answers dirty on an
        // unreadable checkout, and so said this in nearly every real
        // repository.
        println!(
            "Other changes in this checkout stay uncommitted; joy commits only what it wrote."
        );
    }
    let markdown_notes = releases::render_release_markdown(&release);
    git.tag_annotated(&ctx.root, &version, &markdown_notes)?;
    println!(
        "Tag {version} created locally. Next: `{joy} release publish`.",
        joy = crate::JOY
    );
    Ok(())
}

/// The paths a release commit may touch: joy's own directory, plus the
/// files `release.version-files` names, which are the ones
/// `joy release bump` patched. Repository relative, with forward
/// slashes, the way an index entry spells them.
fn joy_owned_paths(root: &std::path::Path) -> Vec<String> {
    let mut paths = vec![store::JOY_DIR.to_string()];
    for file in read_version_files(root) {
        for full in version_bump::expand(root, &file.path).unwrap_or_default() {
            if let Ok(rel) = full.strip_prefix(root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if !rel.is_empty() {
                    paths.push(rel);
                }
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

/// A line `joy release publish` says on its way: the forge it resolved,
/// the push it is about to make, the release it created.
///
/// In `--json` mode stdout carries exactly ONE object and nothing else,
/// and this command's one object is the refusal envelope of
/// [`crate::contact_report::Refusal::fail`]. A progress line on stdout
/// beside it is not slightly wrong, it is unparsable: the agent reads
/// `Pushing to origin...{"version":1,...}`. So in that mode the
/// progress goes to stderr, which is where the rule puts progress and
/// diagnostics anyway; a person at a terminal keeps the lines they
/// have always had.
fn say(line: &str) {
    if crate::output::is_json() {
        eprintln!("{line}");
    } else {
        println!("{line}");
    }
}

fn publish(args: PublishArgs) -> Result<()> {
    let mut ctx = crate::crypt_session::load_context()?;
    crate::auth_gate::enforce(&mut ctx, &Action::CreateRelease, "release")?;

    let project = store::load_project(&ctx.root)?;
    let acronym = project.acronym.as_deref().unwrap_or("JOY");

    let git = vcs::default_vcs();

    let version = match args.version {
        Some(v) if v.starts_with('v') => v,
        Some(v) => format!("v{v}"),
        None => git
            .latest_version_tag(&ctx.root)
            .ok()
            .flatten()
            .ok_or_else(|| anyhow::anyhow!("no local tag to publish; pass an explicit version"))?,
    };

    let release = releases::load_release(&ctx.root, acronym, &version).map_err(|_| {
        anyhow::anyhow!("no release record for {version} (run `joy release record` first)")
    })?;

    // Resolve the forge before pushing. Push + tag-push are not
    // trivially reversible, so we fail early if we can't decide which
    // forge to talk to. The publish step is still idempotent on retry
    // because gh release create dedupes by tag.
    let forge_choice = forge::resolve(&ctx.root, project.forge.as_deref(), args.forge.as_deref())?;
    if let Some(note) = &forge_choice.note {
        say(note);
    }

    let remote = git.default_remote(&ctx.root)?;
    say(&format!("Pushing to {remote}..."));
    // The one failure vocabulary: a refused push says the
    // state, the plain sentence and the one next step, in `--json` mode
    // as the envelope this command's caller reads.
    let host = crate::contact_report::host_of_checkout(&ctx.root);
    git.push(&ctx.root, &remote)
        .map_err(|e| crate::contact_report::Refusal::of(&host, &e).fail())?;
    git.push_tag(&ctx.root, &remote, &version)
        .map_err(|e| crate::contact_report::Refusal::of(&host, &e).fail())?;
    say(&format!("Pushed {version} to {remote}."));

    let markdown_notes = releases::render_release_markdown(&release);
    let title = release
        .title
        .as_deref()
        .map(|t| format!("{version} - {t}"))
        .unwrap_or_else(|| version.clone());
    match forge_choice
        .forge
        .create_release(&ctx.root, &version, &title, &markdown_notes)?
    {
        Some(url) => say(&format!("Forge release created: {url}")),
        None => say("Forge release skipped."),
    }
    Ok(())
}

fn show(args: ShowArgs) -> Result<()> {
    let ctx = crate::crypt_session::load_context()?;
    let project = store::load_project(&ctx.root)?;
    let acronym = project.acronym.as_deref().unwrap_or("JOY");

    match args.version {
        Some(version) => {
            let release = releases::load_release(&ctx.root, acronym, &version)?;
            if crate::output::is_json() {
                return crate::output::emit(&release);
            }
            if args.markdown {
                print_release_markdown(&release);
            } else {
                print_release(&release);
            }
        }
        None => {
            let (_, next_version) = resolve_version(&ctx.root, None, None, None)?;
            let cutoff = event_log::release_cutoff_timestamp(&ctx.root, &next_version)?;
            let closed_ids = event_log::closed_item_ids_since(&ctx.root, cutoff.as_deref())?;

            let previous = releases::latest_version(&ctx.root)?;

            if crate::output::is_json() {
                return crate::output::emit(ReleasePreviewPayload {
                    previous_version: previous.clone(),
                    closed_item_ids: closed_ids.clone(),
                });
            }

            if closed_ids.is_empty() {
                println!("No items closed since last release.");
                std::process::exit(1);
            }

            let prev_str = previous.as_deref().unwrap_or("(none)");

            let header_text = format!(
                "Next release (preview, {} since {})",
                closed_ids.len(),
                prev_str
            );
            println!("{}", color::header(&header_text));

            let all_items = items::load_items(&ctx.root)?;
            print_items_grouped(&closed_ids, &all_items);

            let actors = event_log::actors_for_items(&ctx.root, &closed_ids)?;
            if !actors.is_empty() {
                println!("\n{}", color::label("Contributors:"));
                for a in &actors {
                    println!(
                        "  {} ({} events on {} items)",
                        color::user(&a.id),
                        a.events,
                        a.items
                    );
                }
            }
        }
    }

    Ok(())
}

fn ls() -> Result<()> {
    let ctx = crate::crypt_session::load_context()?;

    let all_releases = releases::load_releases(&ctx.root)?;

    if crate::output::is_json() {
        return crate::output::emit(ReleaseListPayload {
            total: all_releases.len(),
            releases: all_releases,
        });
    }

    if all_releases.is_empty() {
        println!(
            "No releases yet. Create one with: {joy} release bump patch",
            joy = crate::JOY
        );
        return Ok(());
    }

    println!("{}", color::label(&"-".repeat(color::terminal_width())));
    println!(
        "{:<12} {:<12} {:>6}  {}",
        color::label("VERSION"),
        color::label("DATE"),
        color::label("ITEMS"),
        color::label("TITLE"),
    );
    println!("{}", color::label(&"-".repeat(color::terminal_width())));

    for release in &all_releases {
        let title = release.title.as_deref().unwrap_or("");
        println!(
            "{:<12} {:<12} {:>6}  {}",
            color::id(&release.version),
            release.date,
            release.items.total(),
            title,
        );
    }

    println!("{}", color::label(&"-".repeat(color::terminal_width())));
    println!(
        "{}",
        color::label(&color::plural(all_releases.len(), "release"))
    );

    Ok(())
}

/// Read release.version-files from project.yaml via joy-core's raw-YAML
/// helpers (one parser for the mapping-form contract instead of a second
/// re-parse here). Errors collapse to an empty list on purpose: the
/// release path has always treated a missing or unreadable project.yaml
/// as "nothing configured" rather than failing.
fn read_version_files(root: &std::path::Path) -> Vec<version_bump::VersionFile> {
    joy_core::version_files::version_files_get(root)
        .unwrap_or_default()
        .into_iter()
        .map(|path| version_bump::VersionFile { path })
        .collect()
}

fn print_release(release: &Release) {
    let w = color::terminal_width();
    let title_str = release
        .title
        .as_deref()
        .map(|t| format!(" - {t}"))
        .unwrap_or_default();
    let header_text = format!("{}{} ({})", release.version, title_str, release.date);
    println!("{}", color::header(&header_text));

    if let Some(ref desc) = release.description {
        println!("{desc}\n");
    }

    if !release.contributors.is_empty() {
        println!("{}", color::label("Contributors:"));
        for c in &release.contributors {
            // Local terminal view: color::user resolves the opaque id to
            // name/e-mail (ADR-042). render_release_markdown keeps the raw id so
            // published notes stay anonymous.
            println!(
                "  {} ({} events on {} items)",
                color::user(&c.id),
                c.events,
                c.items
            );
        }
        println!();
    }

    let title_max = w.saturating_sub(12);

    let type_groups: &[(&str, &[ReleaseItem])] = &[
        ("Epics", &release.items.epics),
        ("Stories", &release.items.stories),
        ("Tasks", &release.items.tasks),
        ("Bugs", &release.items.bugs),
        ("Reworks", &release.items.reworks),
        ("Decisions", &release.items.decisions),
        ("Ideas", &release.items.ideas),
    ];

    let total: usize = type_groups.iter().map(|(_, items)| items.len()).sum();

    for (label, items) in type_groups {
        if items.is_empty() {
            continue;
        }
        println!("{}:", color::label(label));
        for item in *items {
            println!(
                "  {} {}",
                color::id(&item.id),
                crate::commands::ls::truncate_title(&item.title, title_max)
            );
        }
    }

    if total > 0 {
        let mut stats: Vec<String> = Vec::new();
        for (label, items) in type_groups {
            if !items.is_empty() {
                let singular = label.trim_end_matches('s').to_lowercase();
                stats.push(color::plural(items.len(), &singular));
            }
        }
        println!("{}", color::label(&"-".repeat(w)));
        println!(
            "{}",
            color::label(&format!(
                "{} · {}",
                color::plural(total, "item"),
                stats.join(" · ")
            ))
        );
    }
}

fn print_items_grouped(item_ids: &[String], all_items: &[joy_core::model::item::Item]) {
    let w = color::terminal_width();
    let title_max = w.saturating_sub(12);

    let type_order = [
        (ItemType::Epic, "Epics"),
        (ItemType::Story, "Stories"),
        (ItemType::Task, "Tasks"),
        (ItemType::Bug, "Bugs"),
        (ItemType::Rework, "Reworks"),
        (ItemType::Decision, "Decisions"),
        (ItemType::Idea, "Ideas"),
    ];

    for (item_type, label) in &type_order {
        let group: Vec<_> = item_ids
            .iter()
            .filter_map(|id| all_items.iter().find(|i| &i.id == id))
            .filter(|i| &i.item_type == item_type)
            .collect();

        if group.is_empty() {
            continue;
        }

        println!("\n{}:", color::label(label));
        for item in &group {
            println!(
                "  {} {}",
                color::id(&item.id),
                crate::commands::ls::truncate_title(&item.title, title_max)
            );
        }
    }
}

fn item_link(ri: &ReleaseItem) -> String {
    let filename = item::item_filename(&ri.id, &ri.title);
    format!("[{}](.joy/items/{})", ri.id, filename)
}

fn print_release_markdown(release: &Release) {
    let title_str = release
        .title
        .as_deref()
        .map(|t| format!(" - {t}"))
        .unwrap_or_default();
    println!("# {}{}", release.version, title_str);
    println!();
    println!("**Date:** {}", release.date);

    if let Some(ref prev) = release.previous {
        println!("**Previous:** {prev}");
    }

    if let Some(ref desc) = release.description {
        println!();
        println!("{desc}");
    }

    if !release.contributors.is_empty() {
        println!();
        println!("## Contributors");
        println!();
        for c in &release.contributors {
            // Published markdown stays anonymous: raw id, never the resolved
            // value that Display would emit (ADR-042).
            println!("- {} ({} events on {} items)", c.id.id(), c.events, c.items);
        }
    }

    let type_groups: &[(&str, &[ReleaseItem])] = &[
        ("Epics", &release.items.epics),
        ("Stories", &release.items.stories),
        ("Tasks", &release.items.tasks),
        ("Bugs", &release.items.bugs),
        ("Reworks", &release.items.reworks),
        ("Decisions", &release.items.decisions),
        ("Ideas", &release.items.ideas),
    ];

    let total: usize = type_groups.iter().map(|(_, items)| items.len()).sum();

    for (label, items) in type_groups {
        if items.is_empty() {
            continue;
        }
        println!();
        println!("## {label}");
        println!();
        for ri in *items {
            println!("- {} {}", item_link(ri), ri.title);
        }
    }

    if total > 0 {
        println!();
        println!("---");
        println!("*{}*", color::plural(total, "item"));
    }
}

#[derive(serde::Serialize)]
struct ReleaseListPayload {
    total: usize,
    releases: Vec<joy_core::model::Release>,
}

#[derive(serde::Serialize)]
struct ReleasePreviewPayload {
    previous_version: Option<String>,
    closed_item_ids: Vec<String>,
}
