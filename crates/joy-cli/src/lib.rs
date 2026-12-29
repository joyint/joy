// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

// Nothing of the developer's shell and session reaches the unit tests
// of this crate (JOY-02BB-C7).
#[cfg(test)]
joy_test_env::isolate!();

mod auth_gate;
mod chain;
/// The joy command as a person types it on this system, for every hint
/// that names a command line: `joy.exe` on Windows, where a bare `joy` in
/// PowerShell opens the Windows Game Controllers panel (`joy.cpl`).
pub(crate) const JOY: &str = if cfg!(windows) { "joy.exe" } else { "joy" };
mod color;
mod commands;
mod complete;
mod contact_report;
mod crypt_session;
mod editor;
mod effort;
mod forge;
mod job_handover;
mod member_resolver;
mod migrations;
mod output;
mod passphrase_meter;
mod prompt;
mod update_registry;

use std::io::IsTerminal;

use clap::{CommandFactory, Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "joy",
    version,
    infer_subcommands = true,
    about = "Terminal-native product management",
    // clap 4.5 has no native subcommand grouping. The custom template
    // below omits {subcommands} so we can render a grouped list by
    // hand in `after_help`. Discoverability is preserved: every
    // subcommand still parses, completes, and replies to
    // `joy <cmd> --help`.
    help_template = "\
{about-with-newline}
Usage: {usage}

Options:
{options}{after-help}",
    after_help = "\
Core Commands:
  init       Initialize a new Joy project
  add        Create a new item
  ls         List items
  show       Show item details
  edit       Modify an existing item
  status     Change item status
  comment    Add a comment to an item
  deps       Manage dependencies
  milestone  Manage milestones
  log        Show change history for items

Shortcuts:
  approve  Approve a new item into the backlog (new -> open)
  start    Start working on an item (-> in-progress)
  stop     Stop working on an item (in-progress -> open)
  submit   Send an item to review (-> review)
  rework   Send a reviewed item back to work (review -> in-progress)
  close    Set item status to closed
  reopen   Reopen a closed or deferred item
  defer    Set an item aside (-> deferred)

Discovery & Reporting:
  find     Search items by text
  board    Show or manage boards
  kanban   Show the kanban board
  roadmap  Show the roadmap board
  assign   Assign or unassign items
  rm       Delete an item
  release  Show release notes for a version

Confidentiality:
  auth    Authenticate (enter passphrase to start a session)
  deauth  End the current session
  crypt   Manage Crypt zones, items, paths, and grants

Project & Members:
  project  View or edit project metadata
  config   Show or modify configuration
  ai       AI tool integration
  chat     Inspect the project chats (.joy/chats)
  forge    Sign in to a forge, and see which connector answers
  job      Take a job back from the platform that runs it

Maintenance:
  update       Update the joy binary and sync this repo's joy-managed state
  completions  Generate shell completions
  tutorial     Read the Joy tutorial

Quick start:
  joy init                              Set up a new project
  joy add task \"Fix login bug\"          Create an item
  joy ls                                List all items
  joy start IT-0001                     Start working on it
  joy                                   Show the board

AI tools: run 'joy ai tutorial' for the AI operational guide.

Run 'joy tutorial' for the full guide.
Run 'joy tutorial --interactive' for a chapter menu.\n"
)]
pub(crate) struct Cli {
    // Rationale for the flag (a runner points a sandboxed agent's joy calls
    // at its item checkout) belongs here, not in the help line: help stays
    // one short line per option, and item ids never reach the user.
    /// Run as if joy was started in <PATH>
    #[arg(
        short = 'w',
        long = "working-dir",
        global = true,
        value_name = "PATH",
        value_hint = clap::ValueHint::DirPath,
        env = "JOY_WORKING_DIR"
    )]
    working_dir: Option<std::path::PathBuf>,

    /// Show all items on the board (no limit per column)
    #[arg(short, long)]
    all: bool,

    /// Reverse sort order
    #[arg(short, long)]
    reverse: bool,

    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    /// Session credential. Overrides JOY_SESSION env var.
    #[arg(long, global = true, value_name = "SESSION")]
    session: Option<String>,

    /// Act as this member
    #[arg(long, global = true, value_name = "EMAIL")]
    user: Option<String>,

    /// Passphrase (non-interactive)
    #[arg(long, global = true, value_name = "PASSPHRASE")]
    passphrase: Option<String>,

    /// Read the passphrase from one line on stdin
    #[arg(long = "passphrase-stdin", global = true)]
    passphrase_stdin: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize a new Joy project
    Init(commands::init::InitArgs),
    /// Create a new item
    Add(commands::add::AddArgs),
    /// List items
    Ls(commands::ls::LsArgs),
    /// Show item details
    Show(commands::show::ShowArgs),
    /// Modify an existing item
    Edit(commands::edit::EditArgs),
    /// Change item status
    Status(commands::status::StatusArgs),
    /// Delete an item
    Rm(commands::rm::RmArgs),
    /// Add a comment to an item
    Comment(commands::comment::CommentArgs),
    /// Manage dependencies
    Deps(commands::deps::DepsArgs),
    /// Manage milestones
    Milestone(commands::milestone::MilestoneArgs),
    /// View or edit project metadata
    Project(commands::project::ProjectArgs),
    /// Assign or unassign items
    Assign(commands::assign::AssignArgs),
    /// Show change history for items
    Log(commands::log::LogArgs),
    /// Generate shell completions
    Completions(commands::completions::CompletionsArgs),
    /// Read the Joy tutorial
    Tutorial(commands::tutorial::TutorialArgs),
    /// Show the roadmap board
    Roadmap(BoardOptions),
    /// Show the kanban board
    Kanban(BoardOptions),
    /// Shortcut: approve an item (new -> open)
    Approve(ApproveArgs),
    /// Shortcut: set item status to in-progress
    Start(ShortcutArgs),
    /// Shortcut: stop an in-progress item (in-progress -> open)
    Stop(ShortcutArgs),
    /// Shortcut: set item status to review
    Submit(ShortcutArgs),
    /// Shortcut: send a reviewed item back for rework (review -> in-progress)
    Rework(ShortcutArgs),
    /// Shortcut: set item status to closed
    Close(CloseShortcutArgs),
    /// Shortcut: set item status back to open
    Reopen(ShortcutArgs),
    /// Shortcut: defer an item (set aside from any active state)
    Defer(ShortcutArgs),
    /// Search items by text
    Find(commands::find::FindArgs),
    /// Show release notes for a version
    Release(commands::release::ReleaseArgs),
    /// Sign in to a forge, and see which connector answers
    Forge(commands::forge::ForgeArgs),
    /// Show or manage boards (the kanban when no command given)
    Board(Box<commands::board::BoardArgs>),
    /// Show or modify configuration
    Config(commands::config::ConfigArgs),
    /// AI tool integration
    Ai(commands::ai::AiArgs),
    /// Inspect the project chats (.joy/chats)
    Chat(commands::chat::ChatArgs),
    /// Take a job back from the platform that runs it
    Job(commands::job::JobArgs),
    /// Authenticate (enter passphrase to start a session)
    Auth(commands::auth::AuthArgs),
    /// End the current session
    Deauth(commands::deauth::DeauthArgs),
    /// Manage Crypt zones, items, paths, and grants
    Crypt(commands::crypt::CryptArgs),
    /// Internal: Git merge driver helpers (invoked via .gitattributes).
    Merge(commands::merge::MergeArgs),
    /// Internal: prepare-commit-msg hook helper (invoked via .joy/hooks).
    PrepareCommitMsg(commands::prepare_commit_msg::PrepareCommitMsgArgs),
    /// Update the joy binary and sync this repo's joy-managed state.
    Update(commands::update::UpdateArgs),
}

/// What every board takes, whichever way it is called.
#[derive(clap::Args, Default)]
pub(crate) struct BoardOptions {
    #[command(flatten)]
    pub filter: commands::filter_args::FilterArgs,

    /// Compact output: emoji-only or abbreviations
    #[arg(short = 'S', long)]
    pub short: bool,

    /// Show all items (no limit per group)
    #[arg(short, long)]
    pub all: bool,

    /// Reverse sort order (oldest first instead of newest first)
    #[arg(short, long)]
    pub reverse: bool,

    /// Show hierarchical tree view
    #[arg(long)]
    pub tree: bool,
}

/// Rewrite `joy <cmd...> help` to `joy <cmd...> --help` so users coming
/// from AWS/gcloud-style CLIs (where `help` is a subcommand at every
/// level) get the expected behaviour. The rewrite is conservative: it
/// only fires when the trailing `help` follows a chain of valid clap
/// subcommands. This way positional arguments that happen to be the
/// literal string `help` (e.g. `joy add task help`) are not stolen.
fn rewrite_trailing_help(mut args: Vec<String>, root: &clap::Command) -> Vec<String> {
    if args.last().map(|s| s.as_str()) != Some("help") {
        return args;
    }
    let mut current = root;
    let mut idx = 1;
    let last = args.len() - 1;
    while idx < last {
        match current.find_subcommand(&args[idx]) {
            Some(sub) => {
                current = sub;
                idx += 1;
            }
            None => return args,
        }
    }
    if idx == last {
        args[last] = "--help".to_string();
    }
    args
}

#[derive(clap::Args)]
struct ShortcutArgs {
    /// Item ID (e.g. IT-0001); left out, it is read from the command in front (`joy add ... | joy start`)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(complete::complete_item_id))]
    id: Option<String>,
}

#[derive(clap::Args)]
struct ApproveArgs {
    /// Item ID (e.g. IT-0001); left out, it is read from the command in front (`joy add ... | joy start`)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(complete::complete_item_id))]
    id: Option<String>,

    /// For a job: the platform that runs it
    #[arg(long, value_name = "DOMAIN")]
    platform: Option<String>,
}

#[derive(clap::Args)]
struct CloseShortcutArgs {
    /// Item ID (e.g. IT-0001); left out, it is read from the command in front (`joy add ... | joy start`)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(complete::complete_item_id))]
    id: Option<String>,

    /// When closing a job: close all scope items without prompting
    #[arg(long)]
    items: bool,

    /// When closing a job: leave the scope items untouched
    #[arg(long, conflicts_with = "items")]
    no_items: bool,
}

/// End the run with the error clap itself gives for a wrong call of the
/// subcommand at `path`: the same words, usage line and exit code. For
/// what clap cannot see at parse time (an ID a pipe did not bring, a text
/// option without its value where no editor can open).
pub(crate) fn usage_error(path: &[&str], kind: clap::error::ErrorKind, message: &str) -> ! {
    let mut cmd = Cli::command();
    cmd.build();
    let mut sub = &mut cmd;
    for name in path {
        sub = sub
            .find_subcommand_mut(name)
            .expect("the path names a subcommand of joy");
    }
    sub.error(kind, message).exit()
}

/// What joy says AFTER the command's own output: a hint that must be the
/// last thing on the screen, where it is seen (operator, 2026-10-14:
/// "this repo was last synced with a newer joy" stood above the list of
/// a `joy ls` and scrolled away with it). Said by [`say_what_waits`],
/// which `main` calls once the command and its error, if any, are out.
static SAID_AFTER: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn say_after(words: String) {
    SAID_AFTER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(words);
}

/// Say on stderr what waited for the command's output to end.
pub fn say_what_waits() {
    for words in SAID_AFTER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
    {
        eprintln!("{}", color::hint_on_stderr(&words));
    }
}

/// Detect a binary-version mismatch against the per-clone marker and,
/// when auto-sync is enabled, run the repo sync. Best-effort: any error
/// here is swallowed; never blocks a user-facing command.
///
/// Skipped entirely for `joy update` itself, which runs the sync
/// explicitly with full output, and for `joy completions` which can
/// be invoked outside a project root.
fn auto_sync_repo() {
    let cwd = match std::env::current_dir() {
        Ok(c) => c,
        Err(_) => return,
    };
    let root = match joy_core::store::find_project_root(&cwd) {
        Some(r) => r,
        None => return,
    };

    let current = commands::update::CURRENT_VERSION;

    // Downgrade guard: if the repo was last synced by a newer joy
    // binary, refuse to touch anything and warn once. Running an old
    // binary against newer joy-managed files risks dropping schema
    // fields and rolling templates back. See JOY-016B-A1.
    //
    // The guard, the lazy activation and the sync decision below all
    // ask this clone's git config. They ask it together: every joy
    // invocation comes through here, and each open of the repository
    // is file accesses a slow filesystem makes a person wait for.
    let state = joy_core::init::clone_state(&root);
    let recorded = state
        .as_ref()
        .and_then(|state| state.last_sync_version.clone());
    if let Some(marker) = joy_core::update::marker_ahead(recorded.as_deref(), current) {
        say_after(format!(
            "warning: this repo was last synced with joy {marker}; you are running joy {current}.\n\
             Update joy before continuing to avoid downgrading repo state."
        ));
        return;
    }

    // Always reassert lazy activation (cheap and idempotent). Outside a
    // git repository there is nothing to activate.
    if let Some(state) = &state {
        let _ = joy_core::init::ensure_lazy_activation_for(&root, state);
    }

    // Honour the auto-sync toggle from .joy/config.yaml.
    let config = joy_core::store::load_config();
    if !config.auto_sync {
        return;
    }

    match recorded {
        Some(v) if v == current => {} // already in sync
        recorded => {
            // Run the full sync (lazy-activation + auth update + ai
            // update + stamp marker). Each routine prints its own
            // summary; the trailing one-liner ties them together so the
            // user / AI can spot the version transition.
            let before = joy_core::update::before(&root);
            let _ = commands::update::run_full_sync(&root, false);
            // What the sync changed is committed without a question:
            // changes nobody remembers making get thrown away, and then
            // nobody knows why something stopped working (JOY-02CF-EE).
            use joy_core::git_ops::UpdateCommit;
            let changed = joy_core::update::changed_since(&root, &before);
            let commit = joy_core::git_ops::commit_project_update(
                &root,
                &changed,
                &commands::update::acting(&root),
            );
            let prev = recorded.unwrap_or_else(|| "(never)".to_string());
            match &commit {
                UpdateCommit::Written(id) => eprintln!(
                    "joy {current}: synced this repo (previous marker: {prev}), committed as {}.",
                    commands::update::short_id(id)
                ),
                _ => eprintln!("joy {current}: synced this repo (previous marker: {prev})."),
            }
            if !matches!(commit, UpdateCommit::Written(_)) {
                if let Some(line) = commands::update::commit_line(&commit) {
                    eprintln!("  {line}");
                }
            }
            if let Some(line) = commands::update::left_line(&changed) {
                eprintln!("  {line}");
            }
        }
    }
}

/// Say a forge refusal joy-core met on a path that is not the command's
/// answer, in the words of [`contact_report`]: the state, the
/// plain sentence and the one next step, as one JSON object on stderr in
/// `--json` mode so that stdout stays the command's one envelope.
fn say_a_contact_aside(
    root: &std::path::Path,
    headline: &str,
    tail: &str,
    error: &joy_core::error::JoyError,
) {
    let host = contact_report::host_of_checkout(root);
    contact_report::Refusal::of(&host, error).say_aside(headline, tail);
}

/// Lend joy-core this terminal for the host key question, and
/// only where there is a person at it.
///
/// joy-core owns the one `certificate_check` closure and every
/// known_hosts rule behind it; what it has no way to do is ask. A
/// `Background` or `Delegated` host installs nothing, and a host that
/// installs nothing refuses an unknown key with the file and the line
/// to paste, which is what the rule asks of those two anyway.
fn install_host_key_question(kind: joy_core::host::HostKind) {
    if kind == joy_core::host::HostKind::Interactive {
        joy_core::vcs::certificates::set_trust_prompt(ask_about_a_host_key);
    }
}

/// What a person is shown before joy trusts a host key it has never
/// seen, and what joy would write if they say yes.
///
/// Everything the person needs to compare with the forge's published
/// fingerprint is in the two first lines, in the spelling the forges
/// publish.
fn host_key_question(request: &joy_core::vcs::certificates::TrustRequest) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    let _ = writeln!(
        text,
        "The authenticity of {}:{} cannot be established.",
        request.host, request.port
    );
    let _ = writeln!(
        text,
        "{} key fingerprint is {}.",
        request.key_type, request.fingerprint
    );
    if let Some(published) = request.published.as_deref() {
        let _ = writeln!(text, "{published}");
    }
    if !request.other_types.is_empty() {
        let _ = writeln!(
            text,
            "This host already has lines for {}, and none for {}.",
            request.other_types.join(", "),
            request.key_type
        );
    }
    let _ = writeln!(
        text,
        "joy would add one line to {}.",
        request.file.display()
    );
    text
}

/// Ask it. The question goes on stderr and the answer is read from
/// stdin: the contact this interrupts owns stdout.
fn ask_about_a_host_key(request: &joy_core::vcs::certificates::TrustRequest) -> bool {
    let stdin = std::io::stdin();
    decide_about_a_host_key(request, &mut stdin.lock(), &mut std::io::stderr())
}

/// The question and the answer over one reader and one writer, so that
/// what a person reads before joy writes to `known_hosts`, and what
/// each answer does, are cases and not hope. A closed stdin is NO: joy
/// never trusts a key because nobody was there to refuse it.
fn decide_about_a_host_key(
    request: &joy_core::vcs::certificates::TrustRequest,
    input: &mut impl std::io::BufRead,
    out: &mut impl std::io::Write,
) -> bool {
    let _ = write!(out, "{}", host_key_question(request));
    prompt::yes_or_no("Trust this host key?", false, input, out).unwrap_or(false)
}

/// Whether a panic says that stdout is a pipe whose reader has gone.
/// Windows reports that as error 232 (the pipe is being closed) or 109
/// (the pipe has been ended); the number is the same in every language
/// of the system, the words before it are not.
fn says_closed_pipe(panic_message: &str) -> bool {
    panic_message.starts_with("failed printing to stdout")
        && (panic_message.contains("(os error 232)") || panic_message.contains("(os error 109)"))
}

/// What the signal does on Unix (JOY-031B-EA): when the reader of the
/// output has gone, joy ends without a word. Every other panic goes to
/// the hook that was there before.
fn end_silently_on_a_closed_pipe() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        if panic.payload_as_str().is_some_and(says_closed_pipe) {
            std::process::exit(0);
        }
        before(panic);
    }));
}

/// The CLI entry (the bin shim calls this; the lib form exists so the
/// desktop app can link single-tool setup without a process spawn).
pub fn cli_main() -> anyhow::Result<()> {
    // Match every other Unix CLI: when a downstream consumer closes
    // the pipe (e.g. `joy show ... | head`), let the next write exit
    // the process silently instead of letting Rust's default EPIPE
    // handling turn it into a stderr panic.
    sigpipe::reset();
    // Windows has no such signal, there the write itself fails
    if cfg!(windows) {
        end_silently_on_a_closed_pipe();
    }

    clap_complete::CompleteEnv::with_factory(Cli::command).complete();

    let raw: Vec<String> = std::env::args().collect();
    let mut cli = Cli::parse_from(rewrite_trailing_help(raw, &Cli::command()));

    // Every run keeps its records on the device (JOY-0266-CA): the
    // tracing layer writes OTel-shaped JSON lines to the personal state
    // directory, at the level JOY_LOG or the personal config asks for.
    let _telemetry = joy_telemetry::init("joy-cli", env!("CARGO_PKG_VERSION"));

    // --session overrides JOY_SESSION. Setting the env var here keeps all
    // downstream readers (joy-core identity resolution, crypt_session)
    // unchanged. Precedence: --session > JOY_SESSION > no session.
    if let Some(ref session) = cli.session {
        std::env::set_var("JOY_SESSION", session);
    }
    // --user names the member this one call acts as; `joy auth` makes a
    // session for them, every other command remembers nothing. Carried
    // as JOY_USER so joy-core's identity resolution reads it first.
    if let Some(ref user) = cli.user {
        std::env::set_var("JOY_USER", user);
    }
    // --passphrase and --passphrase-stdin are read by the auth gate
    // wherever a command needs proof (auth_gate.rs), on every command.
    // The auth gate holds them in memory: never in this process's
    // environment, which every child it starts would inherit.
    if cli.passphrase.is_some() && cli.passphrase_stdin {
        anyhow::bail!("--passphrase and --passphrase-stdin are mutually exclusive");
    }
    if let Some(passphrase) = cli.passphrase.take() {
        auth_gate::give_passphrase(passphrase);
    }
    if cli.passphrase_stdin {
        auth_gate::give_passphrase_stdin();
    }

    // Honour -w / --working-dir BEFORE anything that depends on cwd
    // (auto-sync, load_config, find_project_root). The target must be
    // an existing Joy project; otherwise we bail loudly so the user
    // does not run a subcommand against the wrong tree.
    if let Some(ref path) = cli.working_dir {
        let canon = std::fs::canonicalize(path)
            .map_err(|e| anyhow::anyhow!("--working-dir {}: {e}", path.display()))?;
        if joy_core::store::find_project_root(&canon).is_none() {
            anyhow::bail!("--working-dir {}: not a Joy project", canon.display());
        }
        std::env::set_current_dir(&canon)
            .map_err(|e| anyhow::anyhow!("--working-dir {}: {e}", canon.display()))?;
    }

    // Install --json mode before any subcommand runs, so config (which
    // returns early below) and others all see the same flag.
    output::set_mode(if cli.json {
        output::OutputMode::Json
    } else {
        output::OutputMode::Display
    });

    // Who is behind this process, decided ONCE, here, before anything
    // dispatches. Everything downstream reads the answer through
    // `joy_core::host::process_host()` and never looks at the environment
    // again. Two facts go into it: whether a person can be asked anything
    // at all (a terminal on both ends, and not a `--json` run, whose
    // stdout carries one envelope and nothing else), and whether joy's own
    // session variable names a live delegation, which wins over the
    // terminal because an agent that owns a terminal is still an agent.
    //
    // The subcommands git itself invokes are `Background` whoever started
    // them: the hook helper and the merge driver run inside a `git commit`
    // or a `git merge`, where a question has nobody to reach and a prompt
    // would hang the git process that is waiting for them.
    let machine_invoked = matches!(
        &cli.command,
        Some(Commands::PrepareCommitMsg(_)) | Some(Commands::Merge(_))
    );
    joy_core::host::set_process_host(if machine_invoked {
        joy_core::host::HostKind::Background
    } else {
        joy_core::host::HostKind::detect(!cli.json && prompt::is_interactive())
    });

    install_host_key_question(joy_core::host::process_host());

    // ...and this host's way of saying a forge refusal that is not the
    // command's answer, so joy-core's own contacts speak the one
    // vocabulary too. The auto-git push is the one that needed
    // it: with `workflow.auto-git: push` it runs after nearly every joy
    // write, and it said `Warning: auto-git push failed: <prose>` with
    // no state word, no next step and no object under `--json`.
    joy_core::git_ops::set_contact_aside(say_a_contact_aside);

    // Config subcommand handles its own validation, run it before load_config
    // to avoid duplicate warnings for invalid config state.
    if let Some(Commands::Config(args)) = cli.command {
        return commands::config::run(args);
    }

    // JOY-0162 / JOY-0164-B5: keep the merge-driver registration and the
    // per-clone version marker in sync with the current binary.
    // Best-effort, must never fail a user-facing command.
    //
    // Skip for `joy update`: that subcommand runs the sync itself
    // (with full output), and `joy update --check` must not write
    // anything.
    if !matches!(cli.command, Some(Commands::Update(_))) {
        auto_sync_repo();
    }

    let mut config = joy_core::store::load_config();

    // Extract --short from subcommands that support it
    let short_override = match &cli.command {
        None => false, // default board uses cli-level args handled below
        Some(Commands::Board(a)) => match &a.command {
            Some(commands::board::BoardCommand::Show(show)) => show.options.short,
            None => a.options.short,
            Some(_) => false,
        },
        Some(Commands::Kanban(o)) | Some(Commands::Roadmap(o)) => o.short,
        Some(Commands::Ls(a)) => a.short,
        Some(Commands::Show(a)) => a.short,
        _ => false,
    };
    if short_override {
        config.output.short = true;
    }
    color::init(&config.output);

    let show_fortune = matches!(
        &cli.command,
        None | Some(Commands::Ls(_)) | Some(Commands::Roadmap(_)) | Some(Commands::Show(_))
    );

    // Install the per-command member resolver (ADR-042) so every output that
    // names a member resolves the opaque id to a name/e-mail, fail-safe. In open
    // mode this is a pass-through.
    member_resolver::install_member_resolver();

    let result = match cli.command {
        Some(Commands::Init(args)) => commands::init::run(args),
        Some(Commands::Add(args)) => commands::add::run(args),
        Some(Commands::Ls(args)) => commands::ls::run(args),
        Some(Commands::Show(args)) => commands::show::run(args),
        Some(Commands::Edit(args)) => commands::edit::run(args),
        Some(Commands::Status(args)) => commands::status::run(args),
        Some(Commands::Rm(args)) => commands::rm::run(args),
        Some(Commands::Comment(args)) => commands::comment::run(args),
        Some(Commands::Deps(args)) => commands::deps::run(args),
        Some(Commands::Milestone(args)) => commands::milestone::run(args),
        Some(Commands::Project(args)) => commands::project::run(args),
        Some(Commands::Assign(args)) => commands::assign::run(args),
        Some(Commands::Log(args)) => commands::log::run(args),
        Some(Commands::Completions(args)) => commands::completions::run(args, &mut Cli::command()),
        Some(Commands::Tutorial(args)) => commands::tutorial::run(args),
        Some(Commands::Roadmap(options)) => commands::board::roadmap(&options),
        Some(Commands::Kanban(options)) => commands::board::kanban(&options),
        Some(Commands::Approve(args)) => {
            commands::status::run(commands::status::StatusArgs::approve(
                chain::item_id(args.id, &["approve"]),
                args.platform,
            ))
        }
        Some(Commands::Start(args)) => commands::status::run(commands::status::StatusArgs::new(
            chain::item_id(args.id, &["start"]),
            "in-progress".to_string(),
        )),
        Some(Commands::Stop(args)) => commands::status::run(commands::status::StatusArgs::stop(
            chain::item_id(args.id, &["stop"]),
        )),
        Some(Commands::Submit(args)) => commands::status::run(commands::status::StatusArgs::new(
            chain::item_id(args.id, &["submit"]),
            "review".to_string(),
        )),
        Some(Commands::Rework(args)) => commands::status::run(commands::status::StatusArgs::new(
            chain::item_id(args.id, &["rework"]),
            "in-progress".to_string(),
        )),
        Some(Commands::Close(args)) => commands::status::run(commands::status::StatusArgs::close(
            chain::item_id(args.id, &["close"]),
            args.items,
            args.no_items,
        )),
        Some(Commands::Reopen(args)) => commands::status::run(commands::status::StatusArgs::new(
            chain::item_id(args.id, &["reopen"]),
            "open".to_string(),
        )),
        Some(Commands::Defer(args)) => commands::status::run(commands::status::StatusArgs::new(
            chain::item_id(args.id, &["defer"]),
            "deferred".to_string(),
        )),
        Some(Commands::Find(args)) => commands::find::run(args),
        Some(Commands::Release(args)) => commands::release::run(args),
        Some(Commands::Forge(args)) => commands::forge::run(args),
        Some(Commands::Board(args)) => commands::board::run(*args),
        Some(Commands::Config(_)) => unreachable!("handled above"),
        Some(Commands::Ai(args)) => commands::ai::run(args),
        Some(Commands::Chat(args)) => commands::chat::run(args),
        Some(Commands::Job(args)) => commands::job::run(args),
        Some(Commands::Auth(args)) => commands::auth::run(args),
        Some(Commands::Deauth(args)) => commands::deauth::run(args),
        Some(Commands::Crypt(args)) => commands::crypt::run(args),
        Some(Commands::Merge(args)) => commands::merge::run(args),
        Some(Commands::PrepareCommitMsg(args)) => commands::prepare_commit_msg::run(args),
        Some(Commands::Update(args)) => commands::update::run(args),
        None => commands::board::kanban(&BoardOptions {
            all: cli.all,
            reverse: cli.reverse,
            ..Default::default()
        }),
    };

    if show_fortune
        && result.is_ok()
        && config.output.fortune
        && !output::is_json()
        && std::io::stdout().is_terminal()
    {
        if let Some(text) = joy_core::fortune::fortune(config.output.fortune_category.as_ref(), 0.2)
        {
            eprintln!("\n\x1b[2m{text}\x1b[0m");
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite(args: &[&str]) -> Vec<String> {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        rewrite_trailing_help(owned, &Cli::command())
    }

    #[test]
    fn help_after_leaf_command_becomes_double_dash_help() {
        assert_eq!(rewrite(&["joy", "ls", "help"]), &["joy", "ls", "--help"]);
        assert_eq!(
            rewrite(&["joy", "show", "help"]),
            &["joy", "show", "--help"]
        );
        assert_eq!(
            rewrite(&["joy", "board", "help"]),
            &["joy", "board", "--help"]
        );
    }

    #[test]
    fn help_after_nested_subcommand_becomes_double_dash_help() {
        assert_eq!(
            rewrite(&["joy", "project", "member", "help"]),
            &["joy", "project", "member", "--help"]
        );
    }

    #[test]
    fn help_alone_is_left_for_clap_to_handle() {
        // 'joy help' has no preceding subcommand; clap routes this to its
        // built-in top-level help. Rewrite would change it to --help which
        // is equivalent, so allowing the rewrite is harmless.
        assert_eq!(rewrite(&["joy", "help"]), &["joy", "--help"]);
    }

    #[test]
    fn help_as_value_after_positional_is_not_rewritten() {
        // `joy add task help` means "create a task titled help" -- the
        // rewriter must not steal the title. After 'add' clap expects
        // positionals (type, title) not subcommands, so the walker
        // stops at 'task' and refuses to rewrite.
        assert_eq!(
            rewrite(&["joy", "add", "task", "help"]),
            &["joy", "add", "task", "help"]
        );
    }

    #[test]
    fn long_dashed_options_pass_through_untouched() {
        assert_eq!(rewrite(&["joy", "ls", "--mine"]), &["joy", "ls", "--mine"]);
        assert_eq!(
            rewrite(&["joy", "ls", "-T", "bug"]),
            &["joy", "ls", "-T", "bug"]
        );
    }

    /// The question exists where a person does, and nowhere
    /// else. A `Background` or `Delegated` joy that installed one would
    /// hand an unanswerable question to a hook or an agent; joy-core
    /// then treats "nobody was asked" as its own answer and refuses by
    /// name, which is what those two hosts are supposed to get.
    #[test]
    fn only_an_interactive_host_lends_joy_core_a_terminal() {
        use joy_core::host::HostKind;
        use joy_core::vcs::certificates::{clear_trust_prompt, trust_prompt_installed};
        for kind in [HostKind::Background, HostKind::Delegated] {
            clear_trust_prompt();
            install_host_key_question(kind);
            assert!(!trust_prompt_installed(), "{kind} installed a question");
        }
        clear_trust_prompt();
        install_host_key_question(HostKind::Interactive);
        assert!(trust_prompt_installed());
        clear_trust_prompt();
    }

    /// What a person reads before joy appends a line to known_hosts:
    /// the host with its port, the fingerprint in the spelling
    /// the forges publish, the published key when a pin knows one, the
    /// fact that this host is known under other key types, and the file
    /// that would change.
    #[test]
    fn only_a_closed_output_pipe_ends_joy_silently() {
        assert!(says_closed_pipe(
            "failed printing to stdout: The pipe is being closed. (os error 232)"
        ));
        assert!(says_closed_pipe(
            "failed printing to stdout: Die Pipe wurde beendet. (os error 109)"
        ));
        // a full disk behind a redirect is an error a person must see
        assert!(!says_closed_pipe(
            "failed printing to stdout: There is not enough space on the disk. (os error 112)"
        ));
        assert!(!says_closed_pipe(
            "failed printing to stderr: The pipe is being closed. (os error 232)"
        ));
        assert!(!says_closed_pipe("index out of bounds (os error 232)"));
    }

    #[test]
    fn the_host_key_question_says_what_is_being_decided() {
        let request = a_host_key_request();
        let text = host_key_question(&request);
        assert!(
            text.contains("The authenticity of codeberg.org:22 cannot be established."),
            "{text}"
        );
        assert!(
            text.contains("ssh-ed25519 key fingerprint is SHA256:AbCd."),
            "{text}"
        );
        assert!(text.contains("Codeberg publishes this key"), "{text}");
        assert!(
            text.contains("This host already has lines for ssh-rsa, and none for ssh-ed25519."),
            "{text}"
        );
        assert!(text.contains("joy would add one line to"), "{text}");
        assert!(text.contains("known_hosts"), "{text}");
        // The key itself is not the question: the fingerprint is what a
        // person compares, and the blob would only fill the screen.
        assert!(!text.contains("AAAAC3Nz"), "{text}");
    }

    /// Yes appends, no does not, and nobody there is a no. The three
    /// are proved through the same function the engine calls.
    #[test]
    fn each_answer_to_the_host_key_question_does_what_it_says() {
        let request = a_host_key_request();
        for (typed, expected) in [
            ("y\n", true),
            ("yes\n", true),
            ("n\n", false),
            ("\n", false),
            ("", false),
        ] {
            let mut input = typed.as_bytes();
            let mut seen: Vec<u8> = Vec::new();
            let answer = decide_about_a_host_key(&request, &mut input, &mut seen);
            let seen = String::from_utf8(seen).unwrap();
            assert_eq!(answer, expected, "typed {typed:?}: {seen}");
            assert!(seen.contains("Trust this host key? (y/N)"), "{seen}");
        }
    }

    fn a_host_key_request() -> joy_core::vcs::certificates::TrustRequest {
        joy_core::vcs::certificates::TrustRequest {
            host: "codeberg.org".to_string(),
            port: 22,
            key_type: "ssh-ed25519".to_string(),
            fingerprint: "SHA256:AbCd".to_string(),
            file: std::path::PathBuf::from("/home/s/.ssh/known_hosts"),
            line: "codeberg.org ssh-ed25519 AAAAC3Nz".to_string(),
            published: Some("Codeberg publishes this key at docs.codeberg.org".to_string()),
            other_types: vec!["ssh-rsa".to_string()],
        }
    }

    /// Every non-hidden subcommand from the Commands enum must appear
    /// in the grouped command list rendered by `joy --help`. The
    /// help_template drops clap's native subcommand block in favour
    /// of a hand-grouped `after_help` string, so a new subcommand
    /// added to the enum is invisible to users until it is also
    /// listed in `after_help`. This test catches that omission.
    ///
    /// If this test fails:
    ///   1. Open crates/joy-cli/src/main.rs.
    ///   2. Find the `after_help = "\` block on the top-level `Cli`
    ///      `#[command(...)]` attribute.
    ///   3. Add a line for the missing subcommand to the group it
    ///      belongs to (Core Commands / Shortcuts / Discovery &
    ///      Reporting / Confidentiality / Project & Members /
    ///      Maintenance), using the same `<name>  <about>` layout as
    ///      its neighbours. Align the description column with two
    ///      spaces past the longest name in that group.
    ///   4. If the new subcommand is genuinely internal (Git driver,
    ///      default no-arg behaviour, etc.) mark it with
    ///      `#[command(hide = true)]` instead, and this test will
    ///      skip it.
    #[test]
    fn after_help_lists_every_visible_subcommand() {
        let cmd = <Cli as clap::CommandFactory>::command();
        let after_help = cmd
            .get_after_help()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let mut missing: Vec<String> = Vec::new();
        for sub in cmd.get_subcommands() {
            if sub.is_hide_set() {
                continue;
            }
            let name = sub.get_name();
            if !after_help.contains(name) {
                missing.push(name.to_string());
            }
        }
        assert!(
            missing.is_empty(),
            "joy --help is missing these subcommands in its grouped \
             after_help block: {missing:?}. See the comment on this \
             test for the exact fix."
        );
    }

    // The forms of the boards (JOY-02E7-1A): the shortcuts and `board show`
    // take the board options, the old forms are gone and have no alias.
    #[test]
    fn board_forms_parse_and_old_forms_are_gone() {
        let parse = |args: &[&str]| Cli::try_parse_from(args);

        assert!(parse(&["joy", "board"]).is_ok());
        assert!(parse(&["joy", "kanban", "-S", "-a", "--reverse"]).is_ok());
        assert!(parse(&["joy", "roadmap", "-S", "-T", "bug", "-r"]).is_ok());
        assert!(parse(&["joy", "board", "show", "decisions", "-a", "-s", "closed"]).is_ok());
        assert!(parse(&["joy", "board", "show", "ideas"]).is_ok());
        assert!(parse(&["joy", "ideas"]).is_err());
        assert!(parse(&["joy", "board", "show"]).is_err());

        // The saved boards (JOY-02E8-AC): the subcommands of joy milestone,
        // and share and unshare.
        assert!(parse(&["joy", "board", "add", "Mine", "--group", "tag"]).is_ok());
        assert!(parse(&["joy", "board", "add", "Mine"]).is_err());
        assert!(parse(&["joy", "board", "add", "Mine", "--group", "colour"]).is_err());
        assert!(parse(&["joy", "board", "ls"]).is_ok());
        // a show only reads: the filter is pinned with `edit --pin`
        assert!(parse(&["joy", "board", "show", "ID", "-s", "open"]).is_ok());
        assert!(parse(&["joy", "board", "show", "ID", "-s", "open", "--pin"]).is_err());
        assert!(parse(&[
            "joy",
            "board",
            "edit",
            "ID",
            "--title",
            "x",
            "--no-everyone"
        ])
        .is_ok());
        assert!(parse(&["joy", "board", "edit", "ID", "-t", "x"]).is_ok());
        // boards say title like milestones; the first word is gone, with no alias
        assert!(parse(&["joy", "board", "edit", "ID", "--name", "x"]).is_err());
        assert!(parse(&["joy", "board", "edit", "ID", "--everyone", "--no-everyone"]).is_err());
        let edit = |rest: &[&str]| {
            let mut a = vec!["joy", "board", "edit", "ID"];
            a.extend_from_slice(rest);
            parse(&a)
        };
        assert!(edit(&["--add-group", "a", "--rm-group", "b"]).is_ok());
        assert!(edit(&["--groups", "a", "--add-group", "b"]).is_err());
        assert!(edit(&["--tiles"]).is_ok());
        assert!(edit(&["--list"]).is_ok());
        // a saved board stores no tree: it is an option of showing one
        assert!(edit(&["--tree"]).is_err());
        assert!(parse(&["joy", "board", "show", "ID", "--tree"]).is_ok());
        assert!(parse(&["joy", "kanban", "--tree"]).is_ok());
        assert!(edit(&["--tiles", "--list"]).is_err());
        assert!(edit(&["--pin", "--tag", "ui"]).is_ok());
        assert!(edit(&["--unpin", "--tag", "ui"]).is_ok());
        assert!(edit(&["--pin", "--unpin"]).is_err());
        // --groups always replaces: the groups are listed by `show`.
        assert!(edit(&["--groups"]).is_err());
        assert!(edit(&["--groups", "a,b"]).is_ok());
        assert!(edit(&["--groups", "--add-group", "a"]).is_err());
        assert!(edit(&["--ls-groups"]).is_err());
        assert!(parse(&["joy", "board", "add", "Mine", "--group", "tag", "--list"]).is_ok());
        assert!(
            parse(&["joy", "board", "add", "Mine", "--group", "tag", "--tiles", "--list"]).is_err()
        );
        // The first words are gone, with no alias.
        for old in [
            "--attribute",
            "--values",
            "--add-value",
            "--rm-value",
            "--direction",
            "--nesting",
        ] {
            assert!(edit(&[old, "x"]).is_err(), "{old}");
        }
        assert!(parse(&["joy", "board", "rm", "ID", "--force"]).is_ok());
        assert!(parse(&["joy", "board", "share", "ID", "a@b.c"]).is_ok());
        assert!(parse(&["joy", "board", "unshare", "ID", "a@b.c"]).is_ok());
        assert!(parse(&["joy", "board", "share", "ID"]).is_err());

        // -D and -J left `joy`, `joy board` and `joy ls`: decisions and
        // jobs are `joy board show decisions|jobs`; --group left `joy ls`.
        assert!(parse(&["joy", "-D"]).is_err());
        assert!(parse(&["joy", "-J"]).is_err());
        assert!(parse(&["joy", "--decisions"]).is_err());
        assert!(parse(&["joy", "board", "-D"]).is_err());
        assert!(parse(&["joy", "board", "--jobs"]).is_err());
        assert!(parse(&["joy", "ls", "--tree", "--group", "milestone"]).is_err());
        assert!(parse(&["joy", "ls", "-g", "milestone"]).is_err());

        assert!(parse(&["joy", "ls", "-D"]).is_err());
        assert!(parse(&["joy", "ls", "-Ja"]).is_err());
        assert!(parse(&["joy", "ls", "--decisions"]).is_err());
        assert!(parse(&["joy", "ls", "--jobs"]).is_err());
    }
}
