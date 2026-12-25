// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `joy update` -- update joy itself and bring the current repo's
//! joy-managed state in line with it.
//!
//! Two ways and no third for the binary (JOY-030A-F0): a joy the release's
//! installer put in place updates itself through `axoupdater`, which runs
//! the installer of the latest release; every other joy belongs to what
//! installed it, is never touched, and gets that upgrade command named.
//!
//! Per-artefact logic lives in [`crate::update_registry`]. This module
//! is a thin orchestrator: iterate the registry and format rows
//! joy-style.

use std::path::Path;

use anyhow::Result;
use axoupdater::{AxoUpdater, AxoupdateResult};
use clap::Args;

use joy_core::store;

use crate::color;
use crate::migrations::Outcome as DataUpdate;
use crate::update_registry::{self, RowMark, UpdateItem};

/// The name the release's installer writes its receipt under and its
/// assets carry: the Cargo package, not the binary.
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
Updates joy when the installer (get.joyint.com/joy) installed it, and
names the upgrade command of the package manager otherwise. Then
synchronises the current repo's joy-managed state. What the sync
changed goes into one commit; at a terminal joy asks first.

Examples:
  joy update                Update joy, then sync this repo
  joy update --check        Check whether anything would change
  joy update --no-binary    Sync only, do not touch joy itself
  joy update --force        Commit what the sync changed without asking")]
pub struct UpdateArgs {
    /// Read-only audit; exit 2 if stale.
    #[arg(long)]
    pub check: bool,

    /// Do not update joy itself; only run the in-repo sync.
    #[arg(long = "no-binary")]
    pub no_binary: bool,

    /// Commit what the sync changed without asking.
    #[arg(long)]
    pub force: bool,
}

pub fn run(args: UpdateArgs) -> Result<()> {
    if args.check {
        if crate::output::is_json() {
            return run_check_json();
        }
        return run_check();
    }
    if crate::output::is_json() {
        return run_update_json(args.no_binary);
    }

    let cwd = std::env::current_dir()?;
    let project_root = store::find_project_root(&cwd);

    println!("{}", color::header("Joy Update"));
    println!();

    println!("{}", color::section("Binary"));
    if args.no_binary {
        binary_row(
            color::empty_mark(),
            &color::inactive("skipped (--no-binary)"),
        );
    } else {
        print_binary_row(&update_binary(true));
    }
    print_connector_row();

    if let Some(root) = project_root {
        // Downgrade guard: when the marker is ahead of this binary, a
        // newer joy synced this repo, and an older one must not roll its
        // state back. Refuse and name the upgrade. See JOY-016B-A1.
        if let Some(marker) = update_registry::marker_ahead_of(&root, CURRENT_VERSION) {
            println!();
            println!(
                "{}",
                color::footer(&format!(
                    "In-repo sync skipped: this process is still running joy {CURRENT_VERSION} but the repo is at {marker}. \
                     Once joy is updated as shown above, run `joy update` again."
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
    let binary = check_binary();
    print_binary_row(&binary);
    if matches!(binary, Binary::Available) {
        stale = true;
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
    binary: BinaryJson,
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
    binary: BinaryJson,
    repo_root: Option<String>,
    sections: Vec<UpdateSection>,
    refreshed_count: u32,
    /// When the repo was last synced by a newer joy binary, the
    /// running OLD process refuses to roll state back. The marker
    /// version is surfaced here so callers can ask the user to upgrade
    /// joy and re-run `joy update`.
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

/// The binary half of `joy update --json`: this joy, where it came
/// from, what became of its update, and the command that upgrades it.
#[derive(serde::Serialize)]
struct BinaryJson {
    /// `"up_to_date"`, `"update_available"`, `"updated"`, `"failed"`,
    /// `"unmanaged"` (a package manager owns it) or `"skipped"`.
    state: &'static str,
    current_version: &'static str,
    installed_by: &'static str,
    upgrade: String,
    /// Set on `"updated"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    new_version: Option<String>,
    /// Set on `"failed"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// `None` is the update the person skipped with `--no-binary`.
fn binary_json(binary: Option<Binary>) -> BinaryJson {
    let (installed_by, upgrade) = binary_channel();
    let (state, new_version, error) = match binary {
        None => ("skipped", None, None),
        Some(Binary::Foreign) => ("unmanaged", None, None),
        Some(Binary::Current) => ("up_to_date", None, None),
        Some(Binary::Available) => ("update_available", None, None),
        Some(Binary::Updated(new)) => ("updated", Some(new), None),
        Some(Binary::Failed(why)) => ("failed", None, Some(why)),
    };
    BinaryJson {
        state,
        current_version: CURRENT_VERSION,
        installed_by,
        upgrade,
        new_version,
        error,
    }
}

fn run_check_json() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let binary = check_binary();
    let mut has_issues = matches!(binary, Binary::Available);
    let binary = binary_json(Some(binary));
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

fn run_update_json(no_binary: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let project_root = store::find_project_root(&cwd);

    let binary = binary_json((!no_binary).then(|| update_binary(false)));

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

/// What became of joy itself.
#[derive(Debug, PartialEq)]
enum Binary {
    /// Not the installer's: never touched, its upgrade command is named.
    Foreign,
    Current,
    /// A newer release is there (`--check`).
    Available,
    /// Replaced by this version.
    Updated(String),
    /// The update or the check did not work out, and why.
    Failed(String),
}

/// The updater of this joy, when the release's installer put it in place:
/// its receipt is there and names the directory this very binary runs
/// from. `None` for every other joy.
fn updater() -> Option<AxoUpdater> {
    let mut updater = AxoUpdater::new_for(PKG_NAME);
    updater.load_receipt().ok()?;
    updater
        .check_receipt_is_for_this_executable()
        .unwrap_or(false)
        .then_some(updater)
}

/// Whether a newer release is there, for a joy that updates itself.
fn check_binary() -> Binary {
    let Some(mut updater) = own_updater() else {
        return Binary::Foreign;
    };
    checked(updater.is_update_needed_sync())
}

fn checked(needed: AxoupdateResult<bool>) -> Binary {
    match needed {
        Ok(true) => Binary::Available,
        Ok(false) => Binary::Current,
        Err(e) => Binary::Failed(e.to_string()),
    }
}

/// Update a joy that updates itself. `show` lets the installer talk; a
/// `--json` envelope must stay clean.
fn update_binary(show: bool) -> Binary {
    let Some(mut updater) = own_updater() else {
        return Binary::Foreign;
    };
    if !show {
        updater.disable_installer_output();
    }
    match updater.run_sync() {
        Ok(Some(done)) => Binary::Updated(done.new_version.to_string()),
        Ok(None) => Binary::Current,
        Err(e) => Binary::Failed(e.to_string()),
    }
}

/// [`updater`], unless a package manager owns the binary: its path or
/// its package decides before any receipt does.
fn own_updater() -> Option<AxoUpdater> {
    if package_manager().is_some() {
        return None;
    }
    updater()
}

/// The package manager this binary belongs to, read from the binary's own
/// path and what a package left on disk.
fn package_manager() -> Option<(&'static str, String)> {
    // The binary itself, not a link to it: Homebrew links
    // /usr/local/bin/joy into its Cellar on Intel Macs, and
    // /usr/local/bin alone says nothing about who put it there.
    let path = std::env::current_exe()
        .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
        .map(|p| p.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    manager_by_path(&path).or_else(|| system_package(&path, |file| file.exists()))
}

/// Where joy came from and the command that upgrades it there. Anything
/// no package manager and no installer put there (a build tree, an archive
/// unpacked by hand) gets the release page and the package managers.
fn binary_channel() -> (&'static str, String) {
    package_manager()
        .or_else(|| updater().map(|_| ("the installer", install_command().to_string())))
        .unwrap_or(("no package manager", elsewhere()))
}

/// The command that installs joy anew where the installer had put it, in
/// the form the website gives it. The PowerShell installer is offered
/// nowhere, so on Windows this is winget.
fn install_command() -> &'static str {
    if cfg!(windows) {
        "winget install -s winget joyint.joy"
    } else {
        "curl -fsSL get.joyint.com/joy | sh"
    }
}

/// The upgrade of a joy no package manager knows.
fn elsewhere() -> String {
    format!(
        "the archive from {LATEST_RELEASE}, or install through winget, Homebrew, \
         the .deb or .rpm, or the AUR"
    )
}

fn binary_row(mark: &str, words: &str) {
    println!("  {mark}{:<24} {words}", "binary");
}

/// The Binary section: what became of this joy, or, where joy does not
/// update itself, where it came from and how to upgrade it.
fn print_binary_row(binary: &Binary) {
    match binary {
        Binary::Current => binary_row(
            color::check_mark(),
            &color::inactive(&format!("up to date ({CURRENT_VERSION})")),
        ),
        Binary::Available => binary_row(
            color::warn_mark(),
            &color::warning(&format!("update available (current {CURRENT_VERSION})")),
        ),
        Binary::Updated(new) => binary_row(
            color::check_mark(),
            &color::success(&format!("updated {CURRENT_VERSION} -> {new}")),
        ),
        Binary::Failed(why) => {
            binary_row(
                color::warn_mark(),
                &color::warning(&format!("update failed: {why}")),
            );
            println!("      install it anew with: {}", install_command());
        }
        Binary::Foreign => {
            let (installed_by, upgrade) = binary_channel();
            binary_row(
                color::empty_mark(),
                &color::inactive(&format!("joy {CURRENT_VERSION}, {installed_by}")),
            );
            println!("      upgrade with: {upgrade}");
            println!(
                "      {}",
                color::inactive("managed files are re-synced automatically after you upgrade.")
            );
        }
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
    } else if path.contains("\\joy-cli\\bin\\") {
        // The directory the release's .msi installs into, below
        // Program Files unless the person picked another place.
        Some((
            "the .msi installer",
            format!("the new .msi from {LATEST_RELEASE}"),
        ))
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
    let Some((status, hint)) = connector_row(missing, binary_channel().1) else {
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
/// back with `upgrade`, the command of the channel joy came from.
fn connector_row(missing: bool, upgrade: String) -> Option<(&'static str, String)> {
    if !missing {
        return None;
    }
    Some(("missing (joy-forge)", format!("reinstall with: {upgrade}")))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn an_msi_install_is_told_where_the_new_msi_is() {
        assert_eq!(
            manager_by_path(r"\\?\c:\program files\joy-cli\bin\joy.exe"),
            Some((
                "the .msi installer",
                "the new .msi from https://github.com/joyint/joy/releases/latest".to_string()
            ))
        );
        assert_eq!(manager_by_path(r"c:\tools\joy.exe"), None);
    }

    /// A check that failed is a failure and never "up to date".
    #[test]
    fn a_check_that_failed_is_not_up_to_date() {
        assert_eq!(checked(Ok(false)), Binary::Current);
        assert_eq!(checked(Ok(true)), Binary::Available);
        let failed = checked(Err(axoupdater::AxoupdateError::NoInstallerForPackage {}));
        assert!(matches!(failed, Binary::Failed(_)), "{failed:?}");
    }

    #[test]
    fn a_missing_connector_is_named_with_the_command_that_restores_it() {
        assert_eq!(connector_row(false, elsewhere()), None);
        // the manager that owns this joy is the one to ask
        assert_eq!(
            connector_row(true, "cargo install joy-cli".to_string()),
            Some((
                "missing (joy-forge)",
                "reinstall with: cargo install joy-cli".to_string()
            ))
        );
    }

    /// A joy no package manager knows is sent to the release page and
    /// the package managers, never to an installer script.
    #[test]
    fn a_joy_from_nowhere_known_is_sent_to_the_release_page() {
        let upgrade = elsewhere();
        assert!(upgrade.contains(LATEST_RELEASE), "{upgrade}");
        for manager in ["winget", "Homebrew", ".deb", ".rpm", "AUR"] {
            assert!(upgrade.contains(manager), "{upgrade}");
        }
        assert!(!upgrade.contains("curl"), "{upgrade}");
    }
}
