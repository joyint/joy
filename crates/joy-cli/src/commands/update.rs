// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `joy update` -- swap the binary (when this build was distributed via
//! cargo-dist) and bring the current repo's joy-managed state in line
//! with the new binary. See JOY-0164-B5 / JOY-0169-6A.
//!
//! Per-artefact logic lives in [`crate::update_registry`]. This module
//! is a thin orchestrator: iterate the registry, format rows joy-style,
//! and stitch the binary self-update around it.
//!
//! The binary swap is receipt-gated by `axoupdater`: only cargo-dist
//! installer-managed binaries carry the install receipt, so brew /
//! cargo-install / distro-package builds skip the swap with a clear
//! message instead of clobbering a foreign-managed binary.

use std::path::Path;

use anyhow::Result;
use axoupdater::{AxoUpdater, AxoupdateError, ReleaseSource, ReleaseSourceType, Version};
use clap::Args;

use joy_core::store;

use crate::color;
use crate::migrations::Outcome as DataUpdate;
use crate::update_registry::{self, RowMark, UpdateItem};

/// Cargo-dist installer writes the receipt under this name (matches
/// the joy-cli Cargo package name, not the binary name `joy`).
const PKG_NAME: &str = "joy-cli";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Section ordering used in the displayed output. Items are grouped by
/// their `section()` value; within a section the order is the order in
/// which they appear in [`update_registry::all`].
const SECTION_ORDER: &[&str] = &[
    update_registry::SECTION_REPO,
    update_registry::SECTION_GIT,
    update_registry::SECTION_EMBEDDED,
    update_registry::SECTION_AUTH,
    update_registry::SECTION_AI,
];

#[derive(Args)]
#[command(after_help = "\
Updates the joy binary (when distributed via cargo-dist / GitHub
Releases) and synchronises the current repo's joy-managed state. What
the sync changed goes into one commit; at a terminal joy asks first.

Examples:
  joy update                Update binary, then sync this repo
  joy update --check        Check whether anything would change
  joy update --no-binary    Sync only, do not touch the binary
  joy update --force        Commit what the sync changed without asking")]
pub struct UpdateArgs {
    /// Read-only audit; exit 2 if stale.
    #[arg(long)]
    pub check: bool,

    /// Skip the binary self-update; only run the in-repo sync.
    #[arg(long = "no-binary")]
    pub no_binary: bool,

    /// Commit what the sync changed without asking.
    #[arg(long)]
    pub force: bool,
}

pub fn run(args: UpdateArgs) -> Result<()> {
    if !args.no_binary && foreign_install().is_none() {
        let exe = std::env::current_exe().unwrap_or_default();
        if let Some(sentence) =
            unpublished_installer(cfg!(windows), has_receipt(), &exe, install_command())
        {
            anyhow::bail!(sentence);
        }
    }
    if args.check {
        if crate::output::is_json() {
            return run_check_json();
        }
        return run_check();
    }
    if crate::output::is_json() {
        return run_update_json(args);
    }

    let cwd = std::env::current_dir()?;
    let project_root = store::find_project_root(&cwd);

    println!("{}", color::header("Joy Update"));
    println!();

    println!("{}", color::section("Binary"));
    if args.no_binary {
        println!(
            "  {}{:<24} {}",
            color::empty_mark(),
            "binary",
            color::inactive("skipped (--no-binary)")
        );
    } else if let Some((manager, cmd)) = foreign_install() {
        // Foreign-managed binary (e.g. winget): never touch it, just point the
        // user at the right command. Managed files re-sync on the next run.
        println!(
            "  {}{:<24} {}",
            color::empty_mark(),
            "binary",
            color::inactive(&format!("managed by {manager} ({CURRENT_VERSION})"))
        );
        println!("      upgrade with: {cmd}");
        println!(
            "      {}",
            color::inactive("managed files are re-synced automatically after you upgrade.")
        );
    } else {
        let (mark, status) = swap_binary_status();
        println!("  {mark}{:<24} {}", "binary", status);
    }
    print_connector_row();

    if let Some(root) = project_root {
        // Downgrade guard: when the marker is ahead of this running
        // binary, we already did the binary swap above (when the
        // installer supports it), but the in-repo sync must run
        // against the NEW binary, not this still-running OLD process.
        // Refuse to refresh in-repo state from the OLD process and
        // ask the user to re-run. See JOY-016B-A1.
        if let Some(marker) = update_registry::marker_ahead_of(&root, CURRENT_VERSION) {
            println!();
            println!(
                "{}",
                color::footer(&format!(
                    "In-repo sync skipped: this process is still running joy {CURRENT_VERSION} but the repo is at {marker}. \
                     If the binary was updated above, open a new shell and run `joy update` again to refresh repo state."
                ))
            );
            return Ok(());
        }
        let before = joy_core::update::before(&root);
        let mut changed = run_full_sync(&root, true);
        // A project whose data is from an older joy is updated when a
        // person asked for the update and says yes to it (JOY-02CC-C1).
        let data_row = |mark: &str, words: String| {
            println!("{}", color::section("Project data"));
            println!("  {mark}{:<24} {words}", "project data");
            println!();
        };
        match crate::migrations::offer(&root) {
            DataUpdate::NothingWaits => {}
            DataUpdate::Updated => {
                changed += 1;
                data_row(color::check_mark(), color::success("updated"));
            }
            DataUpdate::NotNow | DataUpdate::NobodyToAsk => data_row(
                color::warn_mark(),
                color::warning("from an older joy, some features don't work"),
            ),
        }
        println!();
        let summary = match changed {
            0 => "Joy update complete -- nothing to refresh.".to_string(),
            1 => "Joy update complete -- 1 artefact refreshed.".to_string(),
            n => format!("Joy update complete -- {n} artefacts refreshed."),
        };
        println!("{}", color::footer(&summary));
        commit_what_changed(&root, &before, args.force);
    } else {
        println!();
        println!(
            "{}",
            color::footer("Not inside a Joy project; in-repo sync skipped.")
        );
    }

    Ok(())
}

/// The acting member in the event-log form, or nothing when this machine
/// names nobody: joy-core then asks the project who acts in the checkout.
pub(crate) fn acting(root: &Path) -> String {
    joy_core::identity::resolve_identity(root)
        .map(|identity| identity.log_user())
        .unwrap_or_default()
}

/// Whether `joy update` asks before it commits: only a person at a
/// terminal can be asked, and `--force` says the answer in advance.
fn asks_first(force: bool, at_a_terminal: bool) -> bool {
    !force && at_a_terminal
}

/// What a person typed after `[Y/n]`: an empty line is the default.
pub(crate) fn says_yes(answer: &str) -> bool {
    matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "" | "y" | "yes"
    )
}

/// One line for what became of a sync's changes, `None` when there is
/// nothing to say.
pub(crate) fn commit_line(commit: &joy_core::git_ops::UpdateCommit) -> Option<String> {
    use joy_core::git_ops::UpdateCommit;
    match commit {
        UpdateCommit::Written(id) => Some(format!("Committed as {}.", short_id(id))),
        UpdateCommit::Nothing => None,
        UpdateCommit::Off => Some("Not committed: workflow.auto-git is off.".to_string()),
        UpdateCommit::Left(why) => Some(format!("Not committed: {why}")),
    }
}

/// A commit id the way git abbreviates it.
pub(crate) fn short_id(id: &str) -> &str {
    id.get(..7).unwrap_or(id)
}

/// One line for the files a sync wrote into although they already
/// carried a person's uncommitted changes.
pub(crate) fn left_line(changed: &joy_core::update::Changed) -> Option<String> {
    if changed.left.is_empty() {
        return None;
    }
    Some(format!(
        "Left for you to commit, changed before the sync: {}",
        changed.left.join(", ")
    ))
}

/// Commit what this update changed in the checkout as one commit
/// (JOY-02CF-EE). A person at a terminal is asked first.
fn commit_what_changed(root: &Path, before: &joy_core::update::Before, force: bool) {
    use std::io::{IsTerminal, Write};
    let changed = joy_core::update::changed_since(root, before);
    if let Some(line) = left_line(&changed) {
        println!("{}", color::warning(&line));
    }
    if changed.paths.is_empty() {
        return;
    }
    let at_a_terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if asks_first(force, at_a_terminal) {
        print!("Commit Joy project updates? [Y/n] ");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        if std::io::stdin().read_line(&mut answer).is_err() || !says_yes(&answer) {
            println!("{}", color::inactive("Not committed."));
            return;
        }
    }
    let commit = joy_core::git_ops::commit_project_update(root, &changed, &acting(root));
    if let Some(line) = commit_line(&commit) {
        println!("{line}");
    }
}

/// Iterate the update registry, refreshing every item. Prints joy-style
/// rows ONLY for items that actually changed (terse by design); section
/// headers are printed lazily when the first changed row appears.
/// Returns the total number of refreshed artefacts.
/// Run every registry refresh and return the number of artefacts changed.
///
/// `verbose` controls only the stdout summary. The explicit `joy update`
/// command passes `true` to print the per-section table. The incidental
/// auto-sync (see `auto_sync_repo`) passes `false`: the summary must not reach
/// stdout, or it corrupts the payload of a `--json` command that happens to
/// trigger the one-time sync (JOY-01FF-36). The "synced this repo" banner on
/// stderr already signals the sync to interactive users.
pub(crate) fn run_full_sync(root: &Path, verbose: bool) -> u32 {
    let items = update_registry::all();
    let mut changed = 0u32;
    for section in SECTION_ORDER {
        let mut header_printed = false;
        for item in items.iter().filter(|i| &i.section() == section) {
            let rows = match item.refresh(root) {
                Ok(rs) => rs,
                Err(e) => {
                    eprintln!("warning: refresh of {} failed: {e}", item.section());
                    continue;
                }
            };
            for row in rows {
                if let Some(action) = row.action {
                    changed += 1;
                    if verbose {
                        if !header_printed {
                            println!("{}", color::section(section));
                            header_printed = true;
                        }
                        println!(
                            "  {}{:<24} {}",
                            color::check_mark(),
                            row.name,
                            color::success(action)
                        );
                    }
                }
            }
        }
        if verbose && header_printed {
            println!();
        }
    }
    changed
}

fn run_check() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let mut stale = false;

    println!("{}", color::header("Joy update check"));
    println!();

    println!("{}", color::section("Binary"));
    let mut updater = configured_updater();
    if let Some((manager, cmd)) = foreign_install() {
        println!(
            "  {}{}",
            color::empty_mark(),
            color::inactive(&format!("managed by {manager} ({CURRENT_VERSION})"))
        );
        println!("      upgrade with: {cmd}");
        println!(
            "      {}",
            color::inactive("managed files are re-synced automatically after you upgrade.")
        );
    } else if updater.is_update_needed_sync().unwrap_or(false) {
        stale = true;
        println!(
            "  {}update available {}",
            color::warn_mark(),
            color::warning(&format!("(current {CURRENT_VERSION})"))
        );
    } else {
        println!(
            "  {}up to date {}",
            color::check_mark(),
            color::inactive(&format!("({CURRENT_VERSION})"))
        );
    }
    if print_connector_row() {
        stale = true;
    }

    let Some(root) = store::find_project_root(&cwd) else {
        println!();
        println!("Not inside a Joy project; skipping in-repo checks.");
        if stale {
            std::process::exit(2);
        }
        return Ok(());
    };

    let items = update_registry::all();
    for section in SECTION_ORDER {
        let section_items: Vec<&Box<dyn UpdateItem>> =
            items.iter().filter(|i| &i.section() == section).collect();
        if section_items.is_empty() {
            continue;
        }
        println!();
        println!("{}", color::section(section));
        for item in section_items {
            let rows = match item.check(&root) {
                Ok(rs) => rs,
                Err(e) => {
                    stale = true;
                    println!("  {}error: {e}", color::warn_mark());
                    continue;
                }
            };
            for row in rows {
                let (mark, detail) = match row.mark {
                    RowMark::Ok => (color::check_mark(), color::inactive(&row.detail)),
                    RowMark::Stale => {
                        stale = true;
                        (color::warn_mark(), color::warning(&row.detail))
                    }
                    RowMark::Info => (color::empty_mark(), color::inactive(&row.detail)),
                };
                println!("  {mark}{:<24} {}", row.name, detail);
            }
        }
    }

    println!();
    if stale {
        println!(
            "{}",
            color::footer(&format!(
                "Stale items found -- run {} to refresh.",
                color::label("joy update")
            ))
        );
        std::process::exit(2);
    } else {
        println!("{}", color::footer("All Joy-managed state is up to date."));
    }
    Ok(())
}

// -- JSON output ---------------------------------------------------------

#[derive(serde::Serialize)]
struct CheckPayload {
    binary: BinaryStatus,
    repo_root: Option<String>,
    sections: Vec<CheckSection>,
    has_issues: bool,
}

#[derive(serde::Serialize)]
struct CheckSection {
    name: &'static str,
    rows: Vec<CheckRowJson>,
}

#[derive(serde::Serialize)]
struct CheckRowJson {
    name: String,
    /// `"ok"`, `"stale"`, or `"info"`.
    status: &'static str,
    detail: String,
}

#[derive(serde::Serialize)]
struct UpdatePayload {
    binary: BinaryAction,
    repo_root: Option<String>,
    sections: Vec<UpdateSection>,
    refreshed_count: u32,
    /// When the repo was last synced by a newer joy binary, the
    /// running OLD process refuses to roll state back. The marker
    /// version is surfaced here so callers can ask the user to re-run
    /// `joy update` after the binary swap above takes effect.
    #[serde(skip_serializing_if = "Option::is_none")]
    downgrade_blocked: Option<String>,
    /// The commit that carries what the sync changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    committed: Option<String>,
    /// Why the sync's changes are not committed, when they are not.
    #[serde(skip_serializing_if = "Option::is_none")]
    not_committed: Option<String>,
    /// Files the sync wrote into that already carried a person's
    /// uncommitted changes; they are left to that person.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    left_uncommitted: Vec<String>,
}

#[derive(serde::Serialize)]
struct UpdateSection {
    name: &'static str,
    rows: Vec<UpdateRowJson>,
}

#[derive(serde::Serialize)]
struct UpdateRowJson {
    name: String,
    /// `Some(verb)` if the artefact was changed; `None` if already up
    /// to date.
    action: Option<&'static str>,
}

#[derive(serde::Serialize)]
struct BinaryStatus {
    /// `"up_to_date"`, `"update_available"`, or `"unmanaged"`.
    state: &'static str,
    current_version: &'static str,
}

#[derive(serde::Serialize)]
struct BinaryAction {
    /// `"updated"`, `"already_current"`, `"unmanaged"`, `"skipped"`,
    /// or `"failed"`.
    state: &'static str,
    current_version: &'static str,
    /// Set on `"failed"`.
    error: Option<String>,
    /// Set on `"updated"`.
    old_version: Option<String>,
    /// Set on `"updated"`.
    new_version: Option<String>,
}

fn run_check_json() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let mut updater = configured_updater();
    let binary = if foreign_install().is_some() {
        BinaryStatus {
            state: "unmanaged",
            current_version: CURRENT_VERSION,
        }
    } else if updater.is_update_needed_sync().unwrap_or(false) {
        BinaryStatus {
            state: "update_available",
            current_version: CURRENT_VERSION,
        }
    } else {
        BinaryStatus {
            state: "up_to_date",
            current_version: CURRENT_VERSION,
        }
    };
    let mut has_issues = matches!(binary.state, "update_available");
    let mut sections: Vec<CheckSection> = Vec::new();
    let mut repo_root: Option<String> = None;

    if let Some(root) = store::find_project_root(&cwd) {
        repo_root = Some(root.display().to_string());
        let items = update_registry::all();
        for section in SECTION_ORDER {
            let mut rows: Vec<CheckRowJson> = Vec::new();
            for item in items.iter().filter(|i| &i.section() == section) {
                match item.check(&root) {
                    Ok(rs) => {
                        for row in rs {
                            let status = match row.mark {
                                RowMark::Ok => "ok",
                                RowMark::Stale => {
                                    has_issues = true;
                                    "stale"
                                }
                                RowMark::Info => "info",
                            };
                            rows.push(CheckRowJson {
                                name: row.name,
                                status,
                                detail: row.detail,
                            });
                        }
                    }
                    Err(e) => {
                        has_issues = true;
                        rows.push(CheckRowJson {
                            name: "error".into(),
                            status: "stale",
                            detail: e.to_string(),
                        });
                    }
                }
            }
            if !rows.is_empty() {
                sections.push(CheckSection {
                    name: section,
                    rows,
                });
            }
        }
    }

    crate::output::emit(CheckPayload {
        binary,
        repo_root,
        sections,
        has_issues,
    })?;
    if has_issues {
        std::process::exit(2);
    }
    Ok(())
}

fn run_update_json(args: UpdateArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let project_root = store::find_project_root(&cwd);

    let binary = if args.no_binary {
        BinaryAction {
            state: "skipped",
            current_version: CURRENT_VERSION,
            error: None,
            old_version: None,
            new_version: None,
        }
    } else {
        let mut updater = configured_updater();
        if foreign_install().is_some() {
            BinaryAction {
                state: "unmanaged",
                current_version: CURRENT_VERSION,
                error: None,
                old_version: None,
                new_version: None,
            }
        } else {
            match updater.run_sync() {
                Ok(Some(result)) => BinaryAction {
                    state: "updated",
                    current_version: CURRENT_VERSION,
                    error: None,
                    old_version: Some(format!("{:?}", result.old_version)),
                    new_version: Some(format!("{:?}", result.new_version)),
                },
                Ok(None) => BinaryAction {
                    state: "already_current",
                    current_version: CURRENT_VERSION,
                    error: None,
                    old_version: None,
                    new_version: None,
                },
                // No newer (or no) release is not a failure: already current.
                Err(
                    AxoupdateError::NoStableReleases { .. }
                    | AxoupdateError::ReleaseNotFound { .. }
                    | AxoupdateError::VersionNotFound { .. },
                ) => BinaryAction {
                    state: "already_current",
                    current_version: CURRENT_VERSION,
                    error: None,
                    old_version: None,
                    new_version: None,
                },
                Err(e) => BinaryAction {
                    state: "failed",
                    current_version: CURRENT_VERSION,
                    error: Some(e.to_string()),
                    old_version: None,
                    new_version: None,
                },
            }
        }
    };

    let mut sections: Vec<UpdateSection> = Vec::new();
    let mut refreshed_count = 0u32;
    let mut repo_root: Option<String> = None;
    let mut downgrade_blocked: Option<String> = None;
    let mut committed: Option<String> = None;
    let mut not_committed: Option<String> = None;
    let mut left_uncommitted: Vec<String> = Vec::new();

    if let Some(root) = project_root {
        repo_root = Some(root.display().to_string());
        if let Some(marker) = update_registry::marker_ahead_of(&root, CURRENT_VERSION) {
            // Same contract as the human path: do not roll repo state
            // back from this still-running OLD process. Surface the
            // marker so callers can prompt the user.
            downgrade_blocked = Some(marker);
        } else {
            let before = joy_core::update::before(&root);
            let items = update_registry::all();
            for section in SECTION_ORDER {
                let mut rows: Vec<UpdateRowJson> = Vec::new();
                for item in items.iter().filter(|i| &i.section() == section) {
                    if let Ok(rs) = item.refresh(&root) {
                        for row in rs {
                            if let Some(action) = row.action {
                                refreshed_count += 1;
                                rows.push(UpdateRowJson {
                                    name: row.name,
                                    action: Some(action),
                                });
                            }
                        }
                    }
                }
                if !rows.is_empty() {
                    sections.push(UpdateSection {
                        name: section,
                        rows,
                    });
                }
            }
            // Nobody can be asked through an envelope: what the sync
            // changed is committed (JOY-02CF-EE).
            use joy_core::git_ops::UpdateCommit;
            let changed = joy_core::update::changed_since(&root, &before);
            match joy_core::git_ops::commit_project_update(&root, &changed, &acting(&root)) {
                UpdateCommit::Written(id) => committed = Some(id),
                UpdateCommit::Nothing => {}
                UpdateCommit::Off => not_committed = Some("workflow.auto-git is off".into()),
                UpdateCommit::Left(why) => not_committed = Some(why),
            }
            left_uncommitted = changed.left;
        }
    }

    crate::output::emit(UpdatePayload {
        binary,
        repo_root,
        sections,
        refreshed_count,
        downgrade_blocked,
        committed,
        not_committed,
        left_uncommitted,
    })?;
    Ok(())
}

/// When the running binary has no axoupdater receipt it was installed by a
/// foreign package manager, so `joy update` must not touch it. Infer that
/// manager from the binary's own path and return `(display name, upgrade
/// command)` for an actionable hint. `None` when a receipt is present (the
/// binary is self-update capable). joy never runs the command itself: a failing
/// foreign upgrade must not entangle joy (the receipt-gating of JOY-0164-B5).
/// True when the running binary carries a cargo-dist install receipt.
fn has_receipt() -> bool {
    let mut updater = AxoUpdater::new_for(PKG_NAME);
    updater.load_receipt().is_ok()
}

/// The command that installs joy, in the form a person types on this
/// system: winget on Windows, the installer each release ships on Linux
/// and macOS. The one place this command is written.
fn install_command() -> &'static str {
    if cfg!(windows) {
        "winget install -s winget joyint.joy"
    } else {
        "curl -fsSL https://github.com/joyint/joy/releases/latest/download/joy-cli-installer.sh | sh"
    }
}

/// On Windows joy is installed by winget or from the archive, and no
/// installer script is published for it. A joy there that carries an
/// installer receipt has no release `joy update` could install from:
/// this says so, with the install command and the file to delete.
fn unpublished_installer(
    windows: bool,
    receipt: bool,
    exe: &std::path::Path,
    command: &str,
) -> Option<String> {
    (windows && receipt).then(|| {
        format!(
            "this joy was installed with an installer that is no longer published. \
             Install joy with `{command}`, then delete {}",
            exe.display()
        )
    })
}

/// `Some((manager, cmd))` means the binary is managed elsewhere and joy must
/// not touch it (no network) -- just show the upgrade command. `None` means joy
/// updates it in place: either it carries a cargo-dist receipt, or it sits in
/// the install dir (~/.local/bin, e.g. a `just install` build).
fn foreign_install() -> Option<(&'static str, String)> {
    // The binary itself, not a link to it: Homebrew links
    // /usr/local/bin/joy into its Cellar on Intel Macs, and
    // /usr/local/bin alone says nothing about who put it there.
    let path = std::env::current_exe()
        .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
        .map(|p| p.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if let Some(manager) = manager_by_path(&path) {
        Some(manager)
    } else if let Some(manager) = system_package(&path, |file| file.exists()) {
        Some(manager)
    } else if has_receipt() || path.contains("/.local/bin/") {
        None
    } else {
        // A build tree or a manual copy elsewhere: advise the install
        // command, without touching the network.
        Some(("another installer", install_command().to_string()))
    }
}

/// Where the latest release and its .deb and .rpm packages are.
const LATEST_RELEASE: &str = "https://github.com/joyint/joy/releases/latest";

/// The system package a binary in /usr/bin belongs to, read from what the
/// package left on disk and nothing else: dpkg keeps a file list per
/// installed package, the .rpm puts its licence under the package's own
/// name, the AUR package under its own. `exists` is the file system.
fn system_package(
    path: &str,
    exists: impl Fn(&std::path::Path) -> bool,
) -> Option<(&'static str, String)> {
    if path != "/usr/bin/joy" && path != "/usr/bin/joy-forge" {
        return None;
    }
    let new_package = format!("the new package from {LATEST_RELEASE}");
    if exists(std::path::Path::new("/var/lib/dpkg/info/joyint-joy.list")) {
        Some(("the .deb package joyint-joy", new_package))
    } else if exists(std::path::Path::new(
        "/usr/share/licenses/joyint-joy/LICENSE",
    )) {
        Some(("the .rpm package joyint-joy", new_package))
    } else if exists(std::path::Path::new(
        "/usr/share/licenses/joyint-joy-bin/LICENSE",
    )) {
        Some((
            "the AUR package joyint-joy-bin",
            "yay -Syu joyint-joy-bin".to_string(),
        ))
    } else {
        None
    }
}

/// The package manager a binary at `path` (lower case) belongs to, with
/// the command that upgrades it there.
fn manager_by_path(path: &str) -> Option<(&'static str, String)> {
    if path.contains("microsoft\\winget") || path.contains("microsoft/winget") {
        Some(("winget", "winget upgrade -s winget joyint.joy".to_string()))
    } else if path.contains("/.cargo/") || path.contains("\\.cargo\\") {
        Some(("cargo", "cargo install joy-cli".to_string()))
    } else if path.contains("/cellar/")
        || path.starts_with("/opt/homebrew/")
        || path.contains("/.linuxbrew/")
    {
        // The Cellar on an Intel Mac and in Linuxbrew, /opt/homebrew on
        // Apple silicon, ~/.linuxbrew or /home/linuxbrew/.linuxbrew on Linux.
        Some(("Homebrew", "brew upgrade joyint/tap/joy".to_string()))
    } else {
        None
    }
}

/// The forge connector ships beside `joy` and is not this binary: a
/// machine can have a current `joy` and no `joy-forge`, and "up to date"
/// alone would then be a wrong answer to someone whose release or sign in
/// just failed with `plugin_missing`. This says so, with the
/// command that brings both back. Answers whether the row was printed.
fn print_connector_row() -> bool {
    let missing = joy_core::forge_plugins::FORGE_PLUGINS.iter().all(|spec| {
        joy_core::forge_plugins::resolve_plugin(spec)
            .is_err_and(|error| error.state() == "plugin_missing")
    });
    let Some((status, hint)) = connector_row(missing, foreign_install().map(|(_, cmd)| cmd)) else {
        return false;
    };
    println!(
        "  {}{:<24} {}",
        color::warn_mark(),
        "connector",
        color::warning(status)
    );
    println!("      {hint}");
    true
}

/// What the Binary section says about the forge connector: nothing while
/// one is installed, and otherwise that it is missing and how to get it
/// back. `foreign` is the upgrade command of the manager that owns this
/// `joy`, when there is one; the installer is the answer everywhere else.
fn connector_row(missing: bool, foreign: Option<String>) -> Option<(&'static str, String)> {
    if !missing {
        return None;
    }
    let command = foreign.unwrap_or_else(|| install_command().to_string());
    Some(("missing (joy-forge)", format!("reinstall with: {command}")))
}

/// An updater ready to run. Uses the cargo-dist install receipt when present;
/// otherwise points at the GitHub release source and the running binary's
/// directory, so a receipt-less build (e.g. `just install` into `~/.local/bin`)
/// still checks-and-swaps, overwriting an older local build.
fn configured_updater() -> AxoUpdater {
    let mut updater = AxoUpdater::new_for(PKG_NAME);
    if updater.load_receipt().is_err() {
        updater.set_release_source(ReleaseSource {
            release_type: ReleaseSourceType::GitHub,
            owner: "joyint".to_string(),
            // repo is joyint/joy, but cargo-dist publishes artifacts under the
            // crate/app name joy-cli (joy-cli-installer.sh, joy-cli-*.tar.xz).
            name: "joy".to_string(),
            app_name: "joy-cli".to_string(),
        });
        if let Ok(version) = CURRENT_VERSION.parse::<Version>() {
            let _ = updater.set_current_version(version);
        }
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.to_string_lossy().into_owned()))
        {
            updater.set_install_dir(dir);
        }
    }
    updater
}

/// One-line binary swap result: (mark, status detail). Downloads and swaps in
/// place when a newer release exists; a no-op when up to date. Only genuine
/// problems are reported as failures, never axoupdater's raw wording.
fn swap_binary_status() -> (&'static str, String) {
    let mut updater = configured_updater();
    match updater.run_sync() {
        Ok(Some(result)) => {
            let old = result
                .old_version
                .as_ref()
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let new = result.new_version.to_string();
            (
                color::check_mark(),
                color::success(&format!("updated {old} -> {new}")),
            )
        }
        Ok(None) => (
            color::check_mark(),
            color::inactive(&format!("up to date ({CURRENT_VERSION})")),
        ),
        // No newer (or no) release is not a failure: we already have the latest.
        Err(
            AxoupdateError::NoStableReleases { .. }
            | AxoupdateError::ReleaseNotFound { .. }
            | AxoupdateError::VersionNotFound { .. },
        ) => (
            color::check_mark(),
            color::inactive(&format!("up to date ({CURRENT_VERSION})")),
        ),
        Err(e) => (
            color::warn_mark(),
            color::warning(&format!("update failed: {e}")),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Windows joy from the installer script that is no longer
    /// published ends in the install command and the file to delete,
    /// never in a failed download; nowhere else does this apply.
    #[test]
    fn a_windows_install_from_the_unpublished_installer_is_told_to_use_winget() {
        let exe = std::path::Path::new(r"C:\Users\troi\.local\bin\joy.exe");
        let command = "winget install -s winget joyint.joy";
        let sentence = unpublished_installer(true, true, exe, command).expect("a sentence");
        assert!(sentence.contains("no longer published"), "{sentence}");
        assert!(sentence.contains(command), "{sentence}");
        assert!(
            sentence.contains(r"C:\Users\troi\.local\bin\joy.exe"),
            "{sentence}"
        );
        assert!(unpublished_installer(true, false, exe, command).is_none());
        assert!(unpublished_installer(false, true, exe, command).is_none());
    }

    /// A current `joy` without `joy-forge` is not "up to date" for someone
    /// whose release just failed: the row names the gap and the command,
    /// and says nothing while a connector is there.
    /// `joy update` asks only a person at a terminal, and `--force` is
    /// the answer said in advance (JOY-02CF-EE).
    #[test]
    fn the_question_is_for_a_person_at_a_terminal_without_force() {
        assert!(asks_first(false, true));
        assert!(!asks_first(true, true), "--force never asks");
        assert!(!asks_first(false, false), "nobody there to ask");
        assert!(!asks_first(true, false));
    }

    #[test]
    fn an_empty_line_is_yes_and_only_a_no_declines() {
        for yes in ["", "\n", "y\n", "Y\n", "yes\n", "  y  \n"] {
            assert!(says_yes(yes), "{yes:?}");
        }
        for no in ["n\n", "N\n", "no\n", "later\n"] {
            assert!(!says_yes(no), "{no:?}");
        }
    }

    #[test]
    fn what_became_of_the_changes_is_one_line() {
        use joy_core::git_ops::UpdateCommit;
        assert_eq!(
            commit_line(&UpdateCommit::Written("0123456789abcdef".into())).as_deref(),
            Some("Committed as 0123456.")
        );
        assert_eq!(commit_line(&UpdateCommit::Nothing), None);
        assert_eq!(
            commit_line(&UpdateCommit::Off).as_deref(),
            Some("Not committed: workflow.auto-git is off.")
        );
        assert_eq!(
            commit_line(&UpdateCommit::Left("nobody acts here".into())).as_deref(),
            Some("Not committed: nobody acts here")
        );
        let changed = joy_core::update::Changed {
            left: vec![".gitignore".into(), "SECURITY.md".into()],
            ..Default::default()
        };
        assert_eq!(
            left_line(&changed).as_deref(),
            Some("Left for you to commit, changed before the sync: .gitignore, SECURITY.md")
        );
        assert_eq!(left_line(&joy_core::update::Changed::default()), None);
    }

    #[test]
    fn a_system_package_is_told_where_the_new_one_is() {
        let only = |present: &'static str| {
            move |file: &std::path::Path| file == std::path::Path::new(present)
        };
        let deb = system_package("/usr/bin/joy", only("/var/lib/dpkg/info/joyint-joy.list"));
        assert_eq!(
            deb,
            Some((
                "the .deb package joyint-joy",
                "the new package from https://github.com/joyint/joy/releases/latest".to_string()
            ))
        );
        let rpm = system_package(
            "/usr/bin/joy",
            only("/usr/share/licenses/joyint-joy/LICENSE"),
        );
        assert_eq!(
            rpm.map(|(manager, _)| manager),
            Some("the .rpm package joyint-joy")
        );
        let aur = system_package(
            "/usr/bin/joy",
            only("/usr/share/licenses/joyint-joy-bin/LICENSE"),
        );
        assert_eq!(
            aur,
            Some((
                "the AUR package joyint-joy-bin",
                "yay -Syu joyint-joy-bin".to_string()
            ))
        );
        // a /usr/bin/joy no package of ours names, and a binary elsewhere
        assert_eq!(system_package("/usr/bin/joy", |_| false), None);
        assert_eq!(system_package("/usr/local/bin/joy", |_| true), None);
    }

    #[test]
    fn a_homebrew_install_is_told_to_upgrade_through_brew() {
        let brew = Some(("Homebrew", "brew upgrade joyint/tap/joy".to_string()));
        for path in [
            "/usr/local/cellar/joy/0.24.2/bin/joy",
            "/opt/homebrew/cellar/joy/0.24.2/bin/joy",
            "/opt/homebrew/bin/joy",
            "/home/linuxbrew/.linuxbrew/cellar/joy/0.24.2/bin/joy",
            "/home/someone/.linuxbrew/bin/joy",
        ] {
            assert_eq!(manager_by_path(path), brew, "{path}");
        }
        // what is not Homebrew's stays nobody's
        assert_eq!(manager_by_path("/usr/local/bin/joy"), None);
        assert_eq!(manager_by_path("/home/someone/.local/bin/joy"), None);
        assert_eq!(
            manager_by_path("/home/someone/.cargo/bin/joy").map(|(m, _)| m),
            Some("cargo")
        );
    }

    #[test]
    fn a_missing_connector_is_named_with_the_command_that_restores_it() {
        assert_eq!(connector_row(false, None), None);
        assert_eq!(
            connector_row(true, None),
            Some((
                "missing (joy-forge)",
                format!("reinstall with: {}", install_command())
            ))
        );
        // the manager that owns this joy is the one to ask
        assert_eq!(
            connector_row(true, Some("cargo install joy-cli".to_string())),
            Some((
                "missing (joy-forge)",
                "reinstall with: cargo install joy-cli".to_string()
            ))
        );
    }
}
