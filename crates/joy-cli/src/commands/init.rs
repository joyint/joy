// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use anyhow::Result;
use clap::Args;

use joy_core::error::JoyError;
use joy_core::init::{self, InitOptions};

#[derive(Args)]
#[command(after_help = "\
Creates a .joy/ directory in the current folder with:
  items/         Item storage (YAML files)
  project.yaml   Project metadata (name, acronym)

The acronym is used as prefix for all item and milestone IDs
(e.g. PROJ-0001, PROJ-MS-01). If omitted it is derived from the project name
(a single word gives its first three letters).
If no git repository exists, one is initialized.

If the project is already initialized, sets up your local environment
(git hooks, etc.) without modifying project data.")]
pub struct InitArgs {
    /// Project name (defaults to directory name)
    #[arg(long)]
    pub name: Option<String>,

    /// Project acronym (2-4 uppercase letters, derived from name if omitted)
    #[arg(long)]
    pub acronym: Option<String>,

    /// Project language (ISO 639-1 code, e.g. en, de). Defaults to en.
    #[arg(long)]
    pub language: Option<String>,

    /// Start the project in anonymous privacy mode
    ///
    /// The founder is recorded under an opaque id from the very first written file, so the
    /// git e-mail never lands in a committed project. Authentication is set up
    /// immediately, so a passphrase is required.
    #[arg(long)]
    pub anonymous: bool,
}

pub fn run(args: InitArgs) -> Result<()> {
    let root = std::env::current_dir()?;
    // The host kind is decided at the entry point; this command only reads it.
    // A person at a terminal may be asked for the founding address; a hook, a
    // pipe, a --json run and a delegated agent are refused by name.
    let host = joy_core::host::process_host();
    let options = InitOptions {
        name: args.name,
        acronym: args.acronym,
        user: joy_core::identity::named_user(),
        language: args.language,
        host,
        ask: host
            .may_ask()
            .then(|| Box::new(init::TerminalAsk::stdio()) as Box<dyn init::AskFounderAddress>),
        ..InitOptions::new(root.clone())
    };

    // Anonymous mode is chosen by the --anonymous flag or, interactively, by a
    // Y/n prompt. The prompt is skipped for --json and non-interactive runs
    // (CI, tests), which stay open unless the flag is given.
    let want_anonymous = args.anonymous
        || (!crate::output::is_json()
            && crate::prompt::is_interactive()
            && crate::prompt::ask_yn(
                "Start this project in anonymous privacy mode (keep member e-mails out of the committed files)?",
                false,
            )
            .unwrap_or(false));

    // For an anonymous start, acquire and validate the founder passphrase
    // BEFORE scaffolding. A failure (no passphrase, no TTY, mismatch) must
    // leave nothing on disk, or an e-mail-keyed open project would be written.
    let anon_passphrase = if want_anonymous {
        Some(acquire_founder_passphrase()?)
    } else {
        None
    };

    match init::init(options) {
        Ok(result) => {
            println!(
                "Initialized Joy project in {}",
                result.project_dir.display()
            );
            if result.git_initialized {
                println!("Initialized new Git repository.");
            }
            println!("Commit-msg hook installed.");
            // Render SECURITY.md so a fresh `joy update --check` is clean.
            // project.yaml is at the current schema, so no migration is needed.
            // Staged with joy's other writes for the first commit.
            if matches!(
                joy_core::security_md::render(&root.join("SECURITY.md")),
                Ok(true)
            ) {
                joy_core::git_ops::auto_git_add(&root, &["SECURITY.md"]);
            }

            // Anonymous onboarding runs BEFORE the init auto-commit so the
            // first committed project.yaml is already anonymous and the git
            // e-mail is never committed. run_init establishes the founder,
            // rekeys to the opaque id, writes the encrypted members.yaml and
            // stages the anonymized files.
            if let Some(ref pass) = anon_passphrase {
                println!();
                // The pre-acquired passphrase replaces the global flag for this
                // run, so run_init does not prompt again. The founder is the
                // one init just registered, not git config: an anonymous
                // project may be founded without a git identity.
                crate::auth_gate::give_passphrase(pass.clone());
                crate::commands::auth::run_init(Some(&result.founder), true, true)?;
            }

            println!();
            println!("Get started:");
            for (command, what) in [
                (" add <TYPE> <TITLE>", "Create an item"),
                (" ls", "List items"),
                (" status <ID> <STATUS>", "Change item status"),
                ("", "Board overview"),
            ] {
                println!("  {:<24} {what}", format!("{}{command}", crate::JOY));
            }
            println!();
            println!(
                "Using AI tools? Run '{} ai init' to configure integration.",
                crate::JOY
            );
            let log_user = joy_core::identity::resolve_identity(&root)
                .map(|id| id.log_user())
                .unwrap_or_default();
            joy_core::git_ops::auto_git_post_command(&root, "init", &log_user);
        }
        Err(JoyError::AlreadyInitialized(_)) => {
            println!("Project already initialized. Setting up local environment...");
            let result = init::onboard(&root)?;
            if result.hooks_already_set {
                println!("  Commit-msg hook ... up to date");
            } else {
                println!("  Commit-msg hook ... installed");
            }
            // Self-heal a member-less project (no founder, so `joy project
            // member add` has no key to attest with): register the founder now
            // that an identity exists, asking for the address at a terminal.
            let mut ask = host
                .may_ask()
                .then(|| Box::new(init::TerminalAsk::stdio()) as Box<dyn init::AskFounderAddress>);
            let user = joy_core::identity::named_user();
            match init::ensure_founder(&root, user.as_deref(), host, ask.as_deref_mut())? {
                init::FounderHeal::Registered(email) => {
                    println!("  Registered {email} as the founding member.");
                }
                init::FounderHeal::NoIdentity => {
                    println!();
                    println!("This project has no founding member and nobody to ask for one.");
                    println!("  Name the founding member and re-run:");
                    println!("    {} init --user you@example.com", crate::JOY);
                }
                init::FounderHeal::AlreadyPresent => {}
            }
            println!();
            println!("Local environment ready.");
        }
        Err(e) => return Err(e.into()),
    }

    Ok(())
}

/// Acquire and validate the founder passphrase for `joy init --anonymous`
/// before any file is written: the global `--passphrase` / `--passphrase-stdin`
/// (`JOY_PASSPHRASE`), else an interactive prompt with confirmation.
fn acquire_founder_passphrase() -> Result<String> {
    let interactive = !crate::auth_gate::passphrase_given();
    if interactive {
        eprintln!(
            "Starting an anonymous project. Member e-mails are kept out of the committed files."
        );
        eprintln!("Choose a founder passphrase:");
    }
    let passphrase = crate::commands::auth::read_chosen_passphrase("  Passphrase: ")?;
    joy_core::auth::accept_passphrase(&passphrase)?;
    if interactive {
        let confirm = crate::passphrase_meter::confirm("  Confirm:    ")?;
        if passphrase != confirm {
            anyhow::bail!("passphrases do not match");
        }
    }
    Ok(passphrase)
}
