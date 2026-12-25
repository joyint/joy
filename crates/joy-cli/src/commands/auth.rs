// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use std::path::Path;

use anyhow::Result;
use chrono::Utc;
use clap::{Args, Subcommand};

use joy_core::auth::{
    accept_passphrase, delegation, derive_key, generate_salt, seed as seed_mod, session, token,
    IdentityKeypair, PublicKey, Salt,
};
use joy_core::store;

use crate::color;

#[derive(Args)]
pub struct AuthArgs {
    #[command(subcommand)]
    command: Option<AuthCommand>,

    /// Delegation token for AI auth (or set JOY_TOKEN).
    #[arg(long, global = true)]
    token: Option<String>,

    /// One-time password for first-time member setup.
    #[arg(long, global = true)]
    otp: Option<String>,
}

#[derive(Subcommand)]
enum AuthCommand {
    /// Initialize authentication for this member
    Init,
    /// Show current session status
    Status,
    /// Reset authentication (remove verify_key, kdf_nonce, and session)
    Reset(ResetArgs),
    /// Manage delegation tokens for AI members
    Token(TokenArgs),
    /// Manage your per-(operator, AI) delegations: rotate, list
    Delegation(DelegationArgs),
    /// Change your passphrase
    ///
    /// Re-wraps your identity seed, which stays the same, so chats and zones
    /// keep opening.
    Passphrase(PassphraseArgs),
    /// Recover identity via recovery key, or rotate the recovery key
    Recover(RecoverArgs),
}

#[derive(Args)]
struct RecoverArgs {
    /// Recover identity using the recovery key after passphrase loss.
    /// Prompts for the recovery key (or reads it from --recovery), then
    /// asks for a new passphrase and re-wraps seed_wrap.
    #[arg(long, conflicts_with = "regenerate_key")]
    recovery_key: bool,

    /// Generate a fresh recovery key for an authenticated session and
    /// re-wrap seed_wrap_recovery only. Requires the current passphrase.
    #[arg(long)]
    regenerate_key: bool,

    /// Recovery key (non-interactive, for scripts and tests).
    #[arg(long)]
    recovery: Option<String>,

    /// New passphrase to set after recovery (non-interactive).
    #[arg(long)]
    new_passphrase: Option<String>,
}

#[derive(Args)]
struct PassphraseArgs {
    /// New passphrase (non-interactive, for scripts and tests). Used in
    /// combination with the global --passphrase flag which supplies the
    /// current passphrase.
    #[arg(long)]
    new_passphrase: Option<String>,
}

#[derive(Args)]
struct ResetArgs {
    /// Member to reset (default: yourself). Requires manage capability.
    member: Option<String>,
}

#[derive(Args)]
struct TokenArgs {
    #[command(subcommand)]
    command: TokenCommand,
}

#[derive(Subcommand)]
enum TokenCommand {
    /// Create a delegation token for an AI member
    Add(TokenAddArgs),
}

#[derive(Args)]
struct DelegationArgs {
    #[command(subcommand)]
    command: DelegationCommand,
}

#[derive(Subcommand)]
enum DelegationCommand {
    /// Rotate your delegation keypair for an AI member
    ///
    /// Generates a fresh salt and verifier, invalidates every token you have
    /// issued for this AI, and removes your zone-key wraps for this AI
    /// (re-grant where needed). Other operators' delegations are untouched.
    Rotate(DelegationRotateArgs),
    /// List delegations recorded in project.yaml
    ///
    /// Shows every operator's delegation for the given AI member, or every
    /// (operator, AI) pair when no member id is given.
    Ls(DelegationLsArgs),
}

#[derive(Args)]
struct DelegationRotateArgs {
    /// AI member (e.g. claude)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_ai_member))]
    member: String,
}

#[derive(Args)]
struct DelegationLsArgs {
    /// Optional AI member (e.g. claude). Without it, every AI
    /// member with at least one operator delegation is listed.
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_ai_member))]
    member: Option<String>,
}

#[derive(Args)]
struct TokenAddArgs {
    /// AI member (e.g. claude)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_ai_member))]
    member: String,

    /// Token expiry in hours (default 24; multi-use within the window)
    #[arg(long)]
    ttl: Option<i64>,
}

pub fn run(args: AuthArgs) -> Result<()> {
    // The global `--user` (JOY_USER): here it names who signs in, and
    // the session is made for them. On every other command it is a name
    // for that one call. The passphrase comes from the global flags the
    // same way (see `read_passphrase`).
    let user = joy_core::identity::named_user();
    match args.command {
        Some(AuthCommand::Init) => run_init(user.as_deref(), false, true).map(|_| ()),
        Some(AuthCommand::Status) => run_status(),
        Some(AuthCommand::Reset(a)) => run_reset(a),
        Some(AuthCommand::Token(a)) => run_token(a, user.as_deref()),
        Some(AuthCommand::Delegation(a)) => match a.command {
            DelegationCommand::Rotate(args_) => run_ai_rotate(&args_.member),
            DelegationCommand::Ls(args_) => run_delegation_ls(args_.member.as_deref()),
        },
        Some(AuthCommand::Passphrase(a)) => run_passphrase(a.new_passphrase.as_deref()),
        Some(AuthCommand::Recover(a)) => run_recover(a),
        None => {
            if let Some(otp) = args.otp.as_deref() {
                run_auth_otp(otp, user.as_deref())
            } else {
                run_auth(args.token.as_deref(), user.as_deref())
            }
        }
    }
}

/// Resolve the member-selector for this invocation. `--user` always
/// wins; otherwise this repository's own git config (local before
/// global), then the account the forge tool for the remote's host
/// reports (JOY-02AE-1A). Centralised here so every
/// auth path uses the same rule (JOY-00F3-AE), and the same rule `joy
/// auth init` uses.
fn resolve_user(root: &Path, user_flag: Option<&str>) -> Result<String> {
    let project = store::load_project(root)?;
    name_the_member(root, &project, user_flag)
}

/// The member this auth command is for, and the question a person is
/// asked when nothing names one. `joy auth` is the command that signs
/// in, so it may not answer "run `joy auth`": at a terminal it asks for
/// the address, and where nobody can be asked it names the one way left.
fn name_the_member(
    root: &Path,
    project: &joy_core::model::project::Project,
    user_flag: Option<&str>,
) -> Result<String> {
    match joy_core::identity::acting_member(root, project, user_flag) {
        Ok(member) => Ok(member),
        Err(joy_core::error::JoyError::UnknownActingMember) => {
            if crate::prompt::is_interactive() {
                Ok(crate::prompt::ask_text("Your member address:", None)?)
            } else {
                anyhow::bail!("not signed in: pass `--user <address>`")
            }
        }
        Err(other) => Err(other.into()),
    }
}

/// Resolve token from --token flag or JOY_TOKEN env var.
fn resolve_token(flag: Option<&str>) -> Option<String> {
    flag.map(|s| s.to_string())
        .or_else(|| std::env::var("JOY_TOKEN").ok().filter(|s| !s.is_empty()))
}

/// Read passphrase from flag or prompt interactively.
///
/// When no flag is given and stdin is not a terminal (piped, redirected
/// from `/dev/null`, or otherwise non-interactive), refuse to prompt and
/// surface a clear error. `rpassword` would otherwise reach for
/// `/dev/tty` directly and block indefinitely on terminals where bats /
/// other test harnesses redirected stdin but cannot intercept the
/// controlling TTY.
///
/// `pub(crate)` so every command shares the same rule. The passphrase
/// comes from the global `--passphrase`, else `--passphrase-stdin` (one
/// line, no echo, trailing newline stripped; for GUI frontends and CI
/// pipelines that keep the secret out of the process listing,
/// JOY-018E-21), else the terminal.
pub(crate) fn read_passphrase(prompt: &str) -> Result<String> {
    read_passphrase_with(prompt, hidden_line)
}

/// A passphrase the person CHOOSES (auth init, the OTP redeem, init
/// --anonymous): the same sources as [`read_passphrase`], and at the
/// terminal the prompt with the strength line above it (JOY-02CC-46).
pub(crate) fn read_chosen_passphrase(prompt: &str) -> Result<String> {
    read_passphrase_with(prompt, crate::passphrase_meter::prompt)
}

/// The hidden line rpassword reads, with the prompt erased afterwards so
/// the lingering "Passphrase:" does not read as if Joy had echoed the
/// secret. rpassword emits a trailing CR+LF after the hidden input, so
/// the cursor is on the line *below* the prompt: move up one line, to
/// column 0, and clear it.
fn hidden_line(prompt: &str) -> Result<String> {
    use std::io::IsTerminal;
    let passphrase = rpassword::prompt_password(prompt)?;
    if std::io::stderr().is_terminal() {
        eprint!("\x1b[1A\r\x1b[2K");
        let _ = std::io::Write::flush(&mut std::io::stderr());
    }
    Ok(passphrase)
}

fn read_passphrase_with(
    prompt: &str,
    at_the_terminal: impl FnOnce(&str) -> Result<String>,
) -> Result<String> {
    use std::io::{BufRead, IsTerminal};
    let flag = crate::auth_gate::passphrase_flag();
    let from_stdin = crate::auth_gate::passphrase_from_stdin();
    if let Some(p) = flag {
        return Ok(p);
    }
    if from_stdin {
        let stdin = std::io::stdin();
        let mut line = String::new();
        let read = stdin.lock().read_line(&mut line)?;
        if read == 0 {
            anyhow::bail!("--passphrase-stdin: stdin closed before a passphrase was read");
        }
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        if line.is_empty() {
            anyhow::bail!("--passphrase-stdin: empty input");
        }
        return Ok(line);
    }
    if !std::io::stdin().is_terminal() {
        anyhow::bail!(
            "passphrase required and no terminal to ask: run `joy auth`, \
             or pass --passphrase <value> or --passphrase-stdin"
        );
    }
    // Only here is a prompt printed; piped and --passphrase-stdin paths
    // returned earlier.
    at_the_terminal(prompt)
}

/// A NEW passphrase (`joy auth passphrase`, `joy auth recover`): the
/// `--new-passphrase` flag, else asked at the terminal with the strength
/// line above the prompt. Never the global `--passphrase`, which is the
/// current one.
fn read_new_passphrase(flag: Option<&str>, prompt: &str) -> Result<String> {
    use std::io::IsTerminal;
    if let Some(p) = flag {
        return Ok(p.to_string());
    }
    if !std::io::stdin().is_terminal() {
        anyhow::bail!("new passphrase required: pass --new-passphrase <value> or use a terminal");
    }
    crate::passphrase_meter::prompt(prompt)
}

/// `joy auth init` — first-time setup for the current member.
///
/// Returns the validated passphrase so callers that bootstrap auth as part
/// of a larger flow (e.g. `joy ai init`) can pass it forward to subsequent
/// operations in the same invocation without re-prompting the user.
///
/// `persist_session` is false for exactly those callers: only `joy auth`
/// and `joy auth init` leave a session behind (operator, 2026-09-27).
pub(crate) fn run_init(
    user_flag: Option<&str>,
    anonymous: bool,
    persist_session: bool,
) -> Result<String> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;

    let mut project = store::load_project(&root)?;

    // Determine who we are. The member is NAMED here (JOY-02AE-1A):
    // `--user`, else this repository's own git config,
    // else the forge account. The project is never guessed from, not
    // even when it has exactly one member: the project file travels
    // with every clone.
    let email = name_the_member(&root, &project, user_flag)?;
    let member = project.member_by_email(&email);
    if member.is_none() {
        anyhow::bail!(
            "{} is not a registered project member. Run `joy project member add {}`.",
            joy_core::member_ref::resolve_str(&email),
            joy_core::member_ref::resolve_str(&email)
        );
    }
    let member = member.unwrap();
    if member.verify_key.is_some() {
        anyhow::bail!(
            "{} already has authentication initialized. Use `joy auth` to authenticate.",
            email
        );
    }

    // Get passphrase
    let interactive = !crate::auth_gate::passphrase_given();
    if interactive {
        eprintln!("Setting up authentication for {}.", color::id(&email));
        eprintln!("Choose a passphrase:");
    }
    let passphrase = read_chosen_passphrase("  Passphrase: ")?;
    accept_passphrase(&passphrase)?;

    // Confirm (only in interactive mode)
    if interactive {
        let confirm = crate::passphrase_meter::confirm("  Confirm:    ")?;
        if passphrase != confirm {
            anyhow::bail!("passphrases do not match");
        }
    }

    // Wrapped-seed model (ADR-039): generate a random seed, wrap it under
    // both a passphrase-derived KEK and a recovery-key-derived KEK. The
    // identity keypair derives from the seed and stays stable across
    // passphrase rotation.
    let salt = generate_salt();
    let seed = seed_mod::Seed::generate();
    let recovery = seed_mod::RecoveryKey::generate();
    let wrap_passphrase = seed_mod::wrap_seed_with_passphrase(&seed, &passphrase, &salt)?;
    let wrap_recovery = seed_mod::wrap_seed_with_recovery(&seed, &recovery, &salt)?;
    let keypair = IdentityKeypair::from_seed(seed.as_bytes());
    let public_key = keypair.public_key();

    // ONE enrollment implementation with the desktop app and the platform:
    // the already-enrolled guard, the invitation posture and the four fields.
    // A member who WAS invited is refused here, so an invited slot cannot be
    // claimed with a self-chosen key instead of the OTP (the attestation signs
    // the verifier, not the verify key, and would not catch it).
    joy_core::auth::enroll::apply_enrollment(
        &mut project,
        &email,
        joy_core::auth::enroll::Proof::FirstContact,
        joy_core::auth::enroll::EnrollmentMaterial {
            verify_key: public_key.to_hex(),
            kdf_nonce: salt.to_hex(),
            seed_wrap: wrap_passphrase,
            seed_wrap_recovery: wrap_recovery,
        },
    )?;
    // JOY-00FD-93: close the attestation chain while the founder is the only
    // unattested member.
    joy_core::auth::enroll::reverse_attest_founder(&mut project, &email, &keypair);

    // Determine the on-disk member key. In anonymous mode (ADR-042) the founder
    // is rekeyed to an opaque id before the project file is persisted, so the
    // git e-mail never lands in a written -- let alone committed -- project.yaml.
    // switch_to_anonymous performs the rekey and writes the email_tag verifier
    // plus the encrypted members.yaml; in open mode we just persist as-is.
    let session_member = if anonymous {
        let renamed = joy_core::privacy::switch_to_anonymous(&root, &mut project, seed.as_bytes())?;
        let project_rel = format!("{}/{}", store::JOY_DIR, store::PROJECT_FILE);
        let members_rel = format!(
            "{}/{}",
            store::JOY_DIR,
            joy_core::members_file::MEMBERS_FILE
        );
        joy_core::git_ops::auto_git_add(&root, &[&project_rel, &members_rel]);
        renamed
            .into_iter()
            .find(|(e, _)| *e == email)
            .map(|(_, id)| id)
            .unwrap_or_else(|| email.clone())
    } else {
        store::save_project(&root, &project)?;
        email.clone()
    };

    // Create initial session
    if persist_session {
        let project_id = session::project_id(&root)?;
        let mut session_token =
            session::create_session(&keypair, &session_member, &project_id, None);
        // Anonymous mode (ADR-042): cache the members.yaml zone key so later commands
        // resolve opaque ids without re-entering the passphrase.
        session_token.members_zone_key =
            cached_members_zone_key(&project, &session_member, seed.as_bytes());
        session_token.chat_seed = Some(hex::encode(seed.as_bytes()));
        session::save_session(&project_id, &session_token)?;
    }

    let session_line = if persist_session {
        " Session active (24h)."
    } else {
        ""
    };
    if anonymous {
        println!("Authentication initialized for {email} (anonymous mode).");
        println!(
            "Your e-mail is kept out of the committed files. Public key registered.{session_line}"
        );
    } else {
        println!("Authentication initialized for {email}.");
        println!("Public key registered.{session_line}");
    }
    println!();
    println!("RECOVERY KEY (write this down now, it is shown only once):");
    println!();
    println!("    {}", recovery.to_display_string());
    println!();
    println!(
        "Use it with `{joy} auth recover --recovery-key` if you ever forget",
        joy = crate::JOY
    );
    println!("your passphrase. Joy never stores the plaintext recovery key.");

    // Render SECURITY.md so first-time setup leaves the repo with the
    // canonical explanation of the public auth fields in place. Idempotent.
    let security_path = root.join("SECURITY.md");
    if joy_core::security_md::render(&security_path)? {
        joy_core::git_ops::auto_git_add(&root, &["SECURITY.md"]);
    }

    // Commit trailer must not reveal the e-mail in anonymous mode.
    joy_core::git_ops::auto_git_post_command(&root, "auth init", &session_member);

    Ok(passphrase)
}

/// `joy auth` — authenticate by passphrase (human) or delegation token (AI).
fn run_auth(token_flag: Option<&str>, user_flag: Option<&str>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;

    let project = store::load_project(&root)?;
    let project_id = session::project_id(&root)?;

    // Check for delegation token (--token flag or JOY_TOKEN env var)
    if let Some(token_str) = resolve_token(token_flag) {
        return auth_with_token(&root, &project, &project_id, &token_str);
    }

    // Human authentication via passphrase
    let email = resolve_user(&root, user_flag)?;
    auth_with_passphrase(&root, &project, &email)
}

/// Authenticate a human member via passphrase: the session this leaves
/// behind is THE session of this project on this device; whoever was
/// signed in before is not any more (`session::save_session`).
fn auth_with_passphrase(
    root: &std::path::Path,
    project: &joy_core::model::project::Project,
    email: &str,
) -> Result<()> {
    // In anonymous mode the member map is keyed by the opaque id, not the git
    // e-mail (ADR-042); resolve it so the lookup, session and audit actor share
    // one key. A miss consults the project's forge plugin (JOY-0253-8A):
    // a forge alias address still finds its member. In open mode (or when
    // nothing resolves) this is the e-mail.
    let member_key = joy_core::privacy::member_key_for_email_or_forge(project, root, email, None)
        .unwrap_or_else(|| email.to_string());
    let member = project.member_by_key(&member_key).ok_or_else(|| {
        anyhow::anyhow!(
            "{} is not a registered project member. Run `joy project member add {}`.",
            joy_core::member_ref::resolve_str(email),
            joy_core::member_ref::resolve_str(email)
        )
    })?;

    let public_key_hex = member.verify_key.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "Authentication not initialized for {}. Run `joy auth init`.",
            email
        )
    })?;
    let salt_hex = member
        .kdf_nonce
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("No salt found for {}. Run `joy auth init`.", email))?;

    let public_key = PublicKey::from_hex(public_key_hex)?;
    let salt = Salt::from_hex(salt_hex)?;

    let passphrase = read_passphrase("Passphrase: ")?;

    // ADR-039: legacy entries (no seed_wrap_*) migrate here first, with
    // the interactive recovery-key printout; the shared core login below
    // then finds a wrapped seed. JOY-01EA: the flow itself lives in
    // joy_core::auth::login so the desktop app runs the exact same code.
    if member.seed_wrap.is_none() {
        let key = derive_key(&passphrase, &salt)?;
        let kp = IdentityKeypair::from_derived_key(&key);
        if kp.public_key() != public_key {
            anyhow::bail!("incorrect passphrase");
        }
        migrate_to_wrapped_seed(root, email, &key, &salt, &passphrase)?;
    }

    let outcome = joy_core::auth::login::login(root, email, &passphrase)?;
    if outcome.relocked > 0 {
        println!("Re-locked {} unlocked file(s).", outcome.relocked);
    }
    // Who authenticated, as the person reads it. Not `email`: it may be
    // an opaque `m-<hex>` id in an anonymous project (`--user` can pass
    // one directly) or a forge alias git config still carries, and
    // telling somebody they are either is not what ADR-042 or the alias
    // resolution ask for. The login resolved the real address on
    // its way through members.yaml and hands it back.
    println!(
        "Authenticated as {}. Session active (24h).",
        outcome.address
    );

    Ok(())
}

/// In anonymous mode, the hex-encoded members.yaml zone key for `member_key`,
/// unwrapped with the member's own seed, to cache in the session (ADR-042).
/// `None` in open mode or on any failure.
fn cached_members_zone_key(
    project: &joy_core::model::project::Project,
    member_key: &str,
    seed: &[u8; 32],
) -> Option<String> {
    if project.privacy_mode() != joy_core::model::project::PrivacyMode::Anonymous {
        return None;
    }
    let wrap = project.member_by_key(member_key)?.members_wrap.as_deref()?;
    let zk = joy_crypt::zone::unwrap_for_member(wrap, joy_core::members_file::MEMBERS_ZONE, seed)
        .ok()?;
    Some(hex::encode(zk.as_bytes()))
}

/// JOY-014C-29 lazy migration: convert a legacy member entry (no
/// seed_wrap_*) to the wrapped-seed model on first authenticated `joy
/// auth`. Generates a fresh recovery key and writes both wraps. The
/// keypair is preserved because the legacy `derived_key` becomes the
/// new seed; verify_key stays valid.
fn migrate_to_wrapped_seed(
    root: &std::path::Path,
    email: &str,
    derived_key: &joy_core::auth::DerivedKey,
    kdf_nonce: &Salt,
    _passphrase: &str,
) -> Result<()> {
    let mut project = store::load_project(root)?;

    let seed = seed_mod::Seed::from_derived_key(derived_key);
    let recovery = seed_mod::RecoveryKey::generate();
    // ADR-039: during migration KEK_passphrase happens to equal the
    // seed, so the wrap is structural rather than secret-bearing. After
    // any subsequent passphrase change the wraps decouple naturally.
    let wrap_passphrase = seed_mod::wrap_seed_for_migration(&seed);
    let wrap_recovery = seed_mod::wrap_seed_with_recovery(&seed, &recovery, kdf_nonce)?;

    let m = project
        .member_by_email_mut(email)
        .ok_or_else(|| anyhow::anyhow!("member {} disappeared mid-migration", email))?;
    m.seed_wrap = Some(wrap_passphrase);
    m.seed_wrap_recovery = Some(wrap_recovery);

    store::save_project(root, &project)?;

    println!();
    println!("Auth schema upgraded to the wrapped-seed identity model.");
    println!("RECOVERY KEY (write this down now, it is shown only once):");
    println!();
    println!("    {}", recovery.to_display_string());
    println!();
    println!(
        "Use it with `{joy} auth recover --recovery-key` if you ever forget",
        joy = crate::JOY
    );
    println!("your passphrase. Joy never stores the plaintext recovery key.");
    println!();

    Ok(())
}

/// Authenticate an AI member via delegation token.
fn auth_with_token(
    root: &std::path::Path,
    project: &joy_core::model::project::Project,
    project_id: &str,
    token_str: &str,
) -> Result<()> {
    // Redeem through the shared joy-core path — the SAME code the platform
    // uses in-process (JI-0175-B0): validation, ephemeral proof-of-
    // possession keypair, crypt-scope delegation key, and the F2
    // delegated_by claim all live in one place. The CLI adds only local
    // persistence, the eval-able handle, and the audit event below.
    let redeemed = joy_core::auth::redeem::redeem_ai_session(project, project_id, token_str)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let session_token = redeemed.token;
    let env_value = redeemed.session_env;

    // The session file lands in the local state dir; JOY_SESSION carries
    // the ephemeral private key (ADR-033 §2), never persisted to a config
    // file (that would contradict proof of possession).
    session::save_session(project_id, &session_token)?;

    // Output session handle for eval (stdout) -- SSH-agent pattern.
    // Status message goes to stderr so `eval $(joy auth --token ...)` works.
    // What this AI member may do for the person it acts for, said with
    // the session, so it knows its level and its capabilities from the
    // first moment and has nothing to look up or guess (JI-019D-46). A
    // project from before the member files has no such answer.
    let may = joy_core::auth::grants::applies(project)
        .then(|| {
            joy_core::auth::grants::shown(project, &redeemed.member, Some(&redeemed.delegated_by))
        })
        .filter(|may| may.problem.is_empty());
    if crate::output::is_json() {
        #[derive(serde::Serialize)]
        struct TokenAuthPayload<'a> {
            session_env: String,
            member: &'a str,
            delegated_by: &'a str,
            project_id: &'a str,
            /// The level this AI member works at for its delegator.
            #[serde(skip_serializing_if = "Option::is_none")]
            level: Option<&'a str>,
            /// What it may do for them.
            #[serde(skip_serializing_if = "Option::is_none")]
            capabilities: Option<&'a [String]>,
        }
        crate::output::emit(TokenAuthPayload {
            session_env: env_value.clone(),
            member: &redeemed.member,
            delegated_by: &redeemed.delegated_by,
            project_id,
            level: may.as_ref().map(|may| may.effective_level.as_str()),
            capabilities: may
                .as_ref()
                .map(|may| may.effective_capabilities.as_slice()),
        })?;
    } else {
        println!("export JOY_SESSION={env_value}");
        eprintln!(
            "Authenticated as {} (delegated by {}). Session active (24h).",
            redeemed.member, redeemed.delegated_by
        );
        if let Some(may) = &may {
            eprintln!(
                "Level: {}. Capabilities: {}.",
                may.effective_level,
                may.effective_capabilities.join(", ")
            );
        }
    }

    // Record the delegating operator by their at-rest member key (opaque id in
    // anonymous mode), never the cleartext e-mail from the token claim, so this
    // committed log line carries no PII in anonymous mode (ADR-042).
    let actor = match joy_core::privacy::delegated_by_at_rest(project, &redeemed.delegated_by) {
        Some(operator) => format!("{} delegated-by:{}", redeemed.member, operator),
        None => redeemed.member.clone(),
    };
    joy_core::event_log::log_event_as(
        root,
        joy_core::event_log::EventType::AuthSessionCreated,
        "auth",
        Some(&format!(
            "session created for {} via delegation token",
            redeemed.member
        )),
        &actor,
    );

    Ok(())
}

/// Where `joy auth status` got the member it just named (operator
/// decision 2026-09-19, JOY-02AE-1A), in the words a
/// person can act on.
///
/// The order is `resolve_identity`'s own: a delegation session names the
/// AI and the operator behind it; failing that, the person's own session
/// at this terminal (operator, 2026-09-27); failing that, git config
/// (the repository's own file or the person's global one, read as one
/// merged value, so this does not try to say which of the two it was);
/// failing that, the forge account for the remote's host. The device pin
/// is not in this list any more: `run_status` already refused before
/// calling this function when nothing named a member, so a non-empty
/// member here is always one of the four, checked in the same order.
fn identity_source(
    root: &std::path::Path,
    project: &joy_core::model::project::Project,
    identity: &joy_core::identity::Identity,
) -> String {
    if identity.delegated_by.is_some() {
        return "delegation session in JOY_SESSION".to_string();
    }
    if joy_core::identity::named_user().is_some() {
        return "--user on this call".to_string();
    }
    // A human who is authenticated was found through their own session
    // (the second step of the order, before git config), whatever the
    // config says: that is the one that names them here.
    if identity.authenticated {
        return "your session in this terminal".to_string();
    }
    let member = identity.member.id();
    let (_, config_email) = joy_core::vcs::forge::user_identity(root);
    let config_names_member = config_email
        .as_deref()
        .and_then(|email| joy_core::privacy::member_key_for_email(project, email))
        .as_deref()
        == Some(member);
    if config_names_member {
        return "git config user.email".to_string();
    }
    "the forge account for this remote's host".to_string()
}

/// `joy auth status` — show current session state and any AI sessions
/// the calling user has delegated to.
fn run_status() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;

    let identity =
        joy_core::identity::resolve_identity(&root).map_err(|e| anyhow::anyhow!("{e}"))?;
    // Nothing says who acts here: no delegation session, no git config
    // naming a member, and no forge account naming one either (operator
    // decision 2026-09-19, JOY-02AE-1A). Say the
    // sentence that names the remedy instead of printing "No active
    // session for " with an empty name in it.
    if identity.member.id().trim().is_empty() {
        return Err(joy_core::error::JoyError::UnknownActingMember.into());
    }
    let project = store::load_project(&root)?;
    let project_id = session::project_id(&root)?;
    // Where the answer came from, so a person can see why this machine
    // named them: a delegation session names the AI, git config or the
    // forge account name a human (JOY-02AE-1A). Without this line a
    // machine that answers with a member nobody expected looks like a
    // machine reading somebody's mind.
    let source = identity_source(&root, &project, &identity);

    // AI identities authenticate via the env-carried session (per-session
    // file); humans via their per-member slot. Try env first, slot second.
    let own_session = if identity.authenticated {
        session::current_env_session(&project_id, identity.member.id()).or_else(|| {
            session::load_session(&project_id, &identity.member)
                .ok()
                .flatten()
        })
    } else {
        None
    };
    let expires_in_seconds = own_session
        .as_ref()
        .map(|s| (s.claims.expires - Utc::now()).num_seconds());
    let auth_initialized = project
        .member_by_key(identity.member.id())
        .is_some_and(|m| m.verify_key.is_some());

    // Delegated AI sessions: only the human delegator's own ai_delegations
    // are surfaced here. We do not enumerate sessions delegated by other
    // humans -- that is not this caller's audit surface.
    let delegated_sessions: Vec<DelegatedSession> = project
        .member_by_key(identity.member.id())
        .map(|m| m.ai_delegations.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|ai_id| {
            // Newest live session wins the display; an AI may hold several
            // concurrent sessions (one per redemption, JOY-01E1-E7).
            let sess = session::list_member_sessions(&project_id, &ai_id)
                .ok()
                .and_then(|sessions| {
                    let now = Utc::now();
                    sessions
                        .into_iter()
                        .map(|(_, t)| t)
                        .find(|t| t.claims.expires > now)
                });
            let active = sess.is_some();
            let expires_in_seconds = sess
                .as_ref()
                .map(|s| (s.claims.expires - Utc::now()).num_seconds());
            DelegatedSession {
                member: ai_id.into(),
                active,
                expires_in_seconds,
            }
        })
        .collect();

    if crate::output::is_json() {
        crate::output::emit(AuthStatusPayload {
            authenticated: identity.authenticated,
            member: identity.member.clone(),
            delegated_by: identity.delegated_by.clone(),
            session_present: own_session.is_some(),
            expires_in_seconds,
            auth_initialized,
            delegated_sessions,
        })?;
        if !identity.authenticated {
            std::process::exit(1);
        }
        return Ok(());
    }

    let w = color::terminal_width();
    println!("{}", color::header("Auth Status"));

    println!("{}", color::section("Your session"));
    if identity.authenticated {
        if let Some(sess) = &own_session {
            let remaining = sess.claims.expires - Utc::now();
            println!(
                "  {} {}",
                color::label("Member:    "),
                color::user(&identity.member)
            );
            println!("  {} {}", color::label("Source:    "), source);
            if let Some(ref by) = identity.delegated_by {
                println!("  {} {}", color::label("Delegated: "), by);
            }
            println!(
                "  {} {}h {}m",
                color::label("Expires:   "),
                remaining.num_hours(),
                remaining.num_minutes() % 60
            );
        } else {
            println!(
                "  {}",
                color::warning(&format!(
                    "Authenticated as {} (session file missing).",
                    identity.member
                ))
            );
        }
    } else if auth_initialized {
        println!(
            "  {}",
            color::inactive(&format!(
                "No active session for {}. Run `joy auth` to authenticate.",
                identity.member
            ))
        );
        println!("  {} {}", color::label("Source:    "), source);
    } else {
        println!(
            "  {}",
            color::inactive(&format!(
                "Authentication not initialized for {}. Run `joy auth init`.",
                identity.member
            ))
        );
        println!("  {} {}", color::label("Source:    "), source);
    }

    if !delegated_sessions.is_empty() {
        println!();
        println!("{}", color::section("Delegated AI sessions"));
        for d in &delegated_sessions {
            if d.active {
                let secs = d.expires_in_seconds.unwrap_or(0);
                let hours = secs / 3600;
                let minutes = (secs / 60) % 60;
                println!(
                    "  {} {} {}h {}m",
                    color::user(&d.member),
                    color::check_mark(),
                    hours,
                    minutes
                );
            } else {
                println!(
                    "  {} {}",
                    color::user(&d.member),
                    color::inactive("no active session")
                );
            }
        }
    }

    println!("{}", color::label(&"-".repeat(w)));

    if !identity.authenticated {
        std::process::exit(1);
    }

    Ok(())
}

#[derive(serde::Serialize)]
struct AuthStatusPayload {
    authenticated: bool,
    member: joy_core::member_ref::MemberRef,
    delegated_by: Option<joy_core::member_ref::MemberRef>,
    session_present: bool,
    expires_in_seconds: Option<i64>,
    auth_initialized: bool,
    delegated_sessions: Vec<DelegatedSession>,
}

#[derive(serde::Serialize)]
struct DelegatedSession {
    member: joy_core::member_ref::MemberRef,
    active: bool,
    expires_in_seconds: Option<i64>,
}

/// `joy auth reset [member]` — reset authentication for yourself or another member.
fn run_reset(args: ResetArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;

    let mut project = store::load_project(&root)?;
    // The acting member is resolve_identity's own answer (the delegation
    // session, then git config, then the forge account, since the
    // operator's 2026-09-19 correction, JOY-02AE-1A), and it is already
    // an at-rest member key, which is what `target` is consumed as below.
    let acting = joy_core::identity::acting_human_key(&root)?;

    let target = args.member.as_deref().unwrap_or(&acting);
    let resetting_other = target != acting;

    // Verify the acting user's identity via passphrase
    let acting_member = project
        .member_by_key(&acting)
        .ok_or_else(|| anyhow::anyhow!("{} is not a registered project member.", acting))?;

    if acting_member.verify_key.is_none() {
        anyhow::bail!(
            "Authentication not initialized for {}. Run `joy auth init`.",
            acting
        );
    }

    // Authenticate the acting user
    let passphrase = read_passphrase("Passphrase: ")?;
    let _ = joy_core::auth::unlock_identity(acting_member, &passphrase)?;

    // If resetting another member, check manage capability
    if resetting_other {
        crate::auth_gate::enforce_at(&root, &joy_core::guard::Action::ManageProject, "project")?;
    }

    // Verify target member exists. `target` is consumed throughout this
    // function as an at-rest member key (session removal, audit, display all
    // key off it), so it is resolved by key here too (ADR-042).
    if !project.has_member_key(target) {
        anyhow::bail!("member not found: {}", target);
    }

    // Reset target member's auth fields
    let m = project.member_by_key_mut(target).unwrap();
    m.verify_key = None;
    m.kdf_nonce = None;
    m.seed_wrap = None;
    m.seed_wrap_recovery = None;
    m.enrollment_verifier = None;

    store::save_project(&root, &project)?;

    // Remove own session if resetting self
    let project_id = session::project_id(&root)?;
    if !resetting_other {
        session::remove_session(&project_id, target)?;
    }

    println!("Authentication reset for {}.", color::user(target));
    if resetting_other {
        println!(
            "They can re-initialize with `{joy} auth init`.",
            joy = crate::JOY
        );
    } else {
        println!("Run `{joy} auth init` to set up again.", joy = crate::JOY);
    }

    joy_core::git_ops::auto_git_post_command(&root, &format!("auth reset {}", target), &acting);

    Ok(())
}

/// `joy auth token` — manage delegation tokens.
fn run_token(args: TokenArgs, user_flag: Option<&str>) -> Result<()> {
    match args.command {
        TokenCommand::Add(a) => run_token_add(a, user_flag),
    }
}

/// `joy auth token add <ai-member>` — create a delegation token.
fn run_token_add(args: TokenAddArgs, user_flag: Option<&str>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;
    let email = resolve_user(&root, user_flag)?;
    // The operator's at-rest key (the address in open mode, the opaque id
    // in anonymous mode, ADR-042), then the auth gate: the session of
    // this terminal, else the passphrase asked once.
    let project = store::load_project(&root)?;
    let operator_key =
        joy_core::privacy::member_key_for_email_or_forge(&project, &root, &email, None)
            .unwrap_or_else(|| email.clone());
    let unlocked = crate::auth_gate::unlock(&root, &project, &operator_key)?;

    let (encoded, hours) = create_delegation_token(&root, &unlocked, &args.member, args.ttl)?;

    if crate::output::is_json() {
        #[derive(serde::Serialize)]
        struct TokenAddPayload<'a> {
            member: &'a str,
            token: String,
            ttl_hours: i64,
        }
        return crate::output::emit(TokenAddPayload {
            member: &args.member,
            token: encoded,
            ttl_hours: hours,
        });
    }

    // stdout stays exactly the quoted token so it can be copied or piped
    // without stripping noise (JOY-0185-66). The redeem hint goes to stderr,
    // so it is visible to the operator but not part of the captured token.
    eprintln!(
        "To redeem within {hours}h: {joy} auth --token <TOKEN> --json",
        joy = crate::JOY
    );
    println!("\"{}\"", encoded);

    Ok(())
}

/// The refusal for an id that is no AI member's (JOY-02D1-21): an AI
/// member is known by its name, so the sentence asks for no prefix.
fn not_an_ai_member(id: &str) -> String {
    format!(
        "{id} is not an AI member: an AI member is known by its name, \
         for example claude, and a person by an address"
    )
}

/// Create a delegation token for `ai_member` issued by the human
/// `operator`. Returns `(encoded_token, ttl_hours)`.
///
/// `operator` names the issuing human in EITHER of the two forms a
/// caller can hold: an address a person typed (`joy auth token add
/// --user`), or their at-rest member key, which is what identity
/// resolution answers with and what `joy
/// project member add --with-token` has always passed. It is not an
/// e-mail: in an anonymous project the key is the opaque `m-<hex>` id
/// (ADR-042). The first thing this function does is resolve it to the
/// key, and nothing below looks at the raw string again.
///
/// Shared between `joy auth token add` and `joy project member add
/// --with-token` so both code paths use the same delegation key
/// derivation, project.yaml bookkeeping, and session bootstrap. The
/// caller is responsible for any user-facing output.
pub(crate) fn create_delegation_token(
    root: &Path,
    operator: &crate::auth_gate::Unlocked,
    ai_member: &str,
    ttl_hours_override: Option<i64>,
) -> Result<(String, i64)> {
    let project = store::load_project(root)?;

    if !project.is_ai(ai_member) {
        anyhow::bail!(not_an_ai_member(ai_member));
    }
    if !project.has_member_key(ai_member) {
        anyhow::bail!(
            "{} is not a registered project member. Run `joy project member add {}`.",
            ai_member,
            ai_member
        );
    }

    // The operator came through the auth gate already: their at-rest
    // member key (the opaque id in anonymous mode, ADR-042, which is what
    // sessions, the guard identity and the attestation are keyed by), the
    // key that signs, and the seed the delegation derives from.
    let member_key = operator.member_key.clone();
    let member = project
        .member_by_key(&member_key)
        .ok_or_else(|| anyhow::anyhow!("{} is not a registered project member.", member_key))?;
    let keypair = &operator.keypair;
    let identity_seed = operator.seed;
    let project_id = session::project_id(root)?;

    // Guard: requires manage capability. We construct an explicit
    // Identity from the resolved member id so that --user takes effect
    // here too (otherwise resolve_identity would fall back to the git
    // email and refuse the action, JOY-00F3-AE).
    let identity = joy_core::identity::Identity {
        member: member_key.clone().into(),
        delegated_by: None,
        authenticated: true,
        grant: None,
        job: None,
    };
    joy_core::guard::Guard::load(root)?
        .check(&joy_core::guard::Action::ManageProject, &identity)
        .enforce(root, "project", &identity)?;

    // The delegation private key is never persisted on disk. Three cases:
    //   - no project.yaml entry yet  -> bootstrap: fresh salt, derive
    //     seed, register verifier+salt in one project.yaml write.
    //   - entry has delegation_salt -> re-derive seed from the operator's
    //     passphrase-unwrapped identity seed plus the recorded salt; no
    //     project.yaml write. Verifier double-checked.
    //   - entry has no delegation_salt (legacy random keypair) -> bail
    //     with a rotate-first message; the original seed is unrecoverable.
    let token_grant = joy_core::auth::grants::token_grant(member, ai_member);
    let existing_entry = member.delegation_to(ai_member);
    let existing_public = existing_entry.map(|e| e.delegation_verifier.clone());
    let existing_salt = existing_entry.and_then(|e| e.delegation_salt.clone());

    // `delegation_salt_to_persist` is `Some` only when we end up writing
    // a brand-new project.yaml entry (the bootstrap case). The 32-byte
    // seed comes back so the caller can embed it in the token
    // (ADR-041 §3).
    let (delegation_keypair, delegation_seed, delegation_salt_to_persist): (
        IdentityKeypair,
        [u8; 32],
        Option<String>,
    ) = match (&existing_public, &existing_salt) {
        (None, _) => {
            let new_salt = generate_salt();
            let seed = delegation::derive_delegation_seed(
                &identity_seed,
                &new_salt,
                &project_id,
                ai_member,
            );
            let kp = IdentityKeypair::from_seed(&seed);
            (kp, seed, Some(new_salt.to_hex()))
        }
        (Some(pub_hex), Some(salt_hex)) => {
            let salt = Salt::from_hex(salt_hex)?;
            let seed =
                delegation::derive_delegation_seed(&identity_seed, &salt, &project_id, ai_member);
            let kp = IdentityKeypair::from_seed(&seed);
            if kp.public_key().to_hex() != *pub_hex {
                anyhow::bail!(
                    "Re-derived delegation key for {m} does not match the public key \
                     recorded in project.yaml. The salt or your identity may have been \
                     rotated since this checkout was last updated. Pull the latest \
                     project.yaml and retry, or run `joy auth delegation rotate {m}` to \
                     start a fresh delegation.",
                    m = ai_member
                );
            }
            (kp, seed, None)
        }
        (Some(_), None) => {
            anyhow::bail!(
                "Cannot issue a new token for {m}.\n  \
                 Run:  joy auth delegation rotate {m}\n  \
                 Existing tokens keep working until their TTL expires.",
                m = ai_member
            )
        }
    };

    let new_entry = delegation_salt_to_persist.is_some();
    let delegation_salt_hex = delegation_salt_to_persist;

    // ADR-034 relaxes §3: tokens are multi-use within a single TTL. Default
    // 24h covers a typical working session; human can override with --ttl.
    const DEFAULT_TOKEN_TTL_HOURS: i64 = 24;
    let ttl = Some(
        ttl_hours_override
            .map(chrono::Duration::hours)
            .unwrap_or_else(|| chrono::Duration::hours(DEFAULT_TOKEN_TTL_HOURS)),
    );
    let token_obj = token::create_token(
        token::TokenSigningKeys {
            delegator: keypair,
            delegation: &delegation_keypair,
            delegation_seed: &delegation_seed,
        },
        token::TokenIssueParams {
            // The RESOLVED key, never the string the caller handed in.
            // The claim is what redemption looks the operator up by and
            // what `delegated_by_at_rest` turns into the `delegated-by:`
            // of every committed actor, so a token issued with `--user
            // alice@example.com` used to carry a cleartext address while
            // one issued from the member pin carried `m-<hex>`: the same
            // operator, two spellings, and both ends had to accept both.
            // Issuing the key closes that at the source. In open mode
            // the key IS the address, so nothing changes there; in
            // anonymous mode no address is written into the token at
            // all, which is what ADR-042 asks of everything that leaves
            // this project.
            ai_member,
            human: &member_key,
            project_id: &project_id,
            ttl,
            // What this person allows the AI member right now, so the
            // grant cannot be dropped behind the token's back.
            grant: Some(&token_grant),
            job: None,
        },
    );

    // Persist the delegation public key on first issuance. Subsequent
    // issuances for the same (human, AI) pair produce no project.yaml
    // write since the key is stable (ADR-033).
    let mut project_mut = store::load_project(root)?;
    if new_entry {
        // By the operator's at-rest KEY, the one resolved at the top of
        // this function, and never by their address again. The lookup
        // here used to be `member_by_email_mut` on the caller's raw
        // string, which resolves an ADDRESS through the member map's
        // e-mail matcher. It found the operator while the acting member
        // was still a git config address; once identity resolution
        // started answering with an at-rest member KEY instead,
        // an anonymous project handed this function the
        // operator's opaque `m-<hex>` id, no address matched it, and the
        // `if let` wrote NOTHING. The token was printed all the same, and
        // redeeming it then failed with "no delegation registered for
        // <ai> by <operator>": a token that could never work, from a
        // command that reported success. A member the map cannot find is
        // an error here now, so the next shape of this mistake cannot be
        // a silent one.
        let m = project_mut.member_by_key_mut(&member_key).ok_or_else(|| {
            anyhow::anyhow!(
                "{} is not a registered project member.",
                joy_core::member_ref::resolve_str(&member_key)
            )
        })?;
        m.put_delegation(
            ai_member.to_string(),
            joy_core::model::project::AiDelegationEntry {
                delegation_verifier: delegation_keypair.public_key().to_hex(),
                delegation_salt: delegation_salt_hex.clone(),
                created: chrono::Utc::now(),
                rotated: None,
                grant: None,
                model: None,
            },
        );
    }

    // F4 (JI-0175-B0): give the AI member its own verify_key so chats wrap
    // for it via the ordinary member path, replacing the platform
    // custodian. The FIRST delegation sets it; further delegators (or a
    // second operator) leave an existing key alone, so the member has one
    // stable wrapping key. On revocation the takeover is handled by the
    // rotate path, not here. Doing this at token issuance means the key is
    // in place exactly when the platform gains the delegation to read as
    // the AI.
    let ai_verify = delegation_keypair.public_key().to_hex();
    let set_ai_verify = project_mut
        .member_by_key(ai_member)
        .is_some_and(|m| m.verify_key.is_none());
    if set_ai_verify {
        if let Some(m) = project_mut.member_by_key_mut(ai_member) {
            m.verify_key = Some(ai_verify);
        }
    }

    if new_entry || set_ai_verify {
        store::save_project(root, &project_mut)?;
    }

    let encoded = token::encode_token(&token_obj);
    let hours = ttl_hours_override.unwrap_or(DEFAULT_TOKEN_TTL_HOURS);
    Ok((encoded, hours))
}

/// `joy auth delegation ls [ai-member]` -- list registered delegations.
///
/// Reads `project.yaml`'s `members.*.ai_delegations.*` and prints one
/// row per registered (operator, AI) pair. With a member id, the output
/// is filtered to that AI; without, every (operator, AI) pair is shown.
fn run_delegation_ls(filter_member: Option<&str>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;
    let project = store::load_project(&root)?;

    if let Some(m) = filter_member {
        if !project.is_ai(m) {
            anyhow::bail!(not_an_ai_member(m));
        }
    }

    #[derive(serde::Serialize)]
    struct Row<'a> {
        operator: &'a str,
        ai_member: &'a str,
        delegation_verifier: &'a str,
        created: String,
        rotated: Option<String>,
    }

    let mut rows: Vec<Row<'_>> = Vec::new();
    for (operator, member) in project.members() {
        for (ai, entry) in &member.ai_delegations {
            if let Some(filter) = filter_member {
                if filter != ai {
                    continue;
                }
            }
            rows.push(Row {
                operator,
                ai_member: ai,
                delegation_verifier: &entry.delegation_verifier,
                created: entry.created.format("%Y-%m-%d %H:%M UTC").to_string(),
                rotated: entry
                    .rotated
                    .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string()),
            });
        }
    }

    if crate::output::is_json() {
        return crate::output::emit(rows);
    }

    if rows.is_empty() {
        match filter_member {
            Some(m) => println!("No delegations registered for {m}."),
            None => println!("No AI delegations registered."),
        }
        return Ok(());
    }

    let op_w = rows.iter().map(|r| r.operator.len()).max().unwrap_or(8);
    let ai_w = rows.iter().map(|r| r.ai_member.len()).max().unwrap_or(8);
    println!(
        "{:<op_w$}  {:<ai_w$}  {:<22}  ROTATED",
        "OPERATOR",
        "AI MEMBER",
        "CREATED",
        op_w = op_w,
        ai_w = ai_w
    );
    for r in &rows {
        println!(
            "{:<op_w$}  {:<ai_w$}  {:<22}  {}",
            r.operator,
            r.ai_member,
            r.created,
            r.rotated.as_deref().unwrap_or("-"),
            op_w = op_w,
            ai_w = ai_w
        );
    }
    Ok(())
}

/// `joy auth passphrase` - change the current member's passphrase.
///
/// Verifies the current passphrase against the stored public key,
/// derives a fresh keypair from the new passphrase + a fresh salt,
/// writes the new public_key and salt, and invalidates any active
/// session for this member. Attestations on this member remain valid
/// because `public_key` is not in the signed_fields set (JOY-00FB-58).
fn run_passphrase(new_flag: Option<&str>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;

    let mut project = store::load_project(&root)?;

    let acting = joy_core::identity::acting_human_key(&root)?;
    let member = project
        .member_by_key(&acting)
        .ok_or_else(|| anyhow::anyhow!("{} is not a registered project member", acting))?;
    let current_pub_hex = member.verify_key.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "Authentication not initialized for {}. Run `joy auth init`.",
            acting
        )
    })?;
    let current_salt_hex = member
        .kdf_nonce
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("No salt registered for {}.", acting))?;
    let current_pub = PublicKey::from_hex(current_pub_hex)?;
    let current_salt = Salt::from_hex(current_salt_hex)?;

    let current_pass = read_passphrase("Current passphrase: ")?;

    // ADR-039: in the wrapped-seed model the seed and keypair are stable
    // across passphrase rotation; we only re-wrap seed_wrap.
    // Legacy entries (no seed_wrap_*) are migrated transparently first
    // and then re-wrapped under the new passphrase.
    let seed = if let Some(wrap_hex) = member.seed_wrap.as_deref() {
        seed_mod::unwrap_seed_with_passphrase(wrap_hex, &current_pass, &current_salt)?
    } else {
        let current_key = derive_key(&current_pass, &current_salt)?;
        let current_kp = IdentityKeypair::from_derived_key(&current_key);
        if current_kp.public_key() != current_pub {
            anyhow::bail!("incorrect passphrase");
        }
        // Same migration path as auth_with_passphrase: derived_key
        // becomes the seed.
        let migrated_seed = seed_mod::Seed::from_derived_key(&current_key);
        let recovery = seed_mod::RecoveryKey::generate();
        let m = project.member_by_key_mut(&acting).unwrap();
        m.seed_wrap = Some(seed_mod::wrap_seed_for_migration(&migrated_seed));
        m.seed_wrap_recovery = Some(seed_mod::wrap_seed_with_recovery(
            &migrated_seed,
            &recovery,
            &current_salt,
        )?);
        // Recovery key must reach the user; print before continuing so a
        // crash mid-rewrap leaves the recovery path intact.
        println!();
        println!("Auth schema upgraded to the wrapped-seed identity model.");
        println!("RECOVERY KEY (write this down now, it is shown only once):");
        println!();
        println!("    {}", recovery.to_display_string());
        println!();
        migrated_seed
    };

    // The new passphrase is read separately so that --passphrase-stdin (if
    // present) refers to the *current* passphrase only -- a single stdin
    // line carries one secret, not two. Use --new-passphrase or the
    // interactive prompt for the new one.
    let new_pass = read_new_passphrase(new_flag, "New passphrase:     ")?;
    joy_core::auth::check_new_passphrase(&current_pass, &new_pass)?;
    if new_flag.is_none() {
        let confirm = crate::passphrase_meter::confirm("Confirm:            ")?;
        if confirm != new_pass {
            anyhow::bail!("passphrases do not match");
        }
    }

    // Re-wrap the seed under the new passphrase KEK. kdf_nonce stays
    // stable so seed_wrap_recovery remains valid (recovery key is not
    // rotated by this command). verify_key does not change because the
    // keypair derives from the unchanged seed.
    let new_wrap_passphrase = seed_mod::wrap_seed_with_passphrase(&seed, &new_pass, &current_salt)?;

    let m = project.member_by_key_mut(&acting).unwrap();
    m.seed_wrap = Some(new_wrap_passphrase);
    store::save_project(&root, &project)?;

    let project_id = session::project_id(&root)?;
    let _ = session::remove_session(&project_id, &acting);

    println!("Passphrase changed for {}.", color::user(&acting));
    println!(
        "Prior sessions are invalidated. Run `{joy} auth` to start a fresh session.",
        joy = crate::JOY
    );

    joy_core::git_ops::auto_git_post_command(&root, "auth passphrase", &acting);

    Ok(())
}

/// `joy auth recover` - recovery-key paths (ADR-039).
///
/// `--recovery-key`: passphrase-loss recovery. User provides their
/// recovery key plus a new passphrase. Joy unwraps the seed via the
/// recovery KEK, re-wraps it under the new passphrase KEK, leaves the
/// recovery wrap untouched. Identity keypair is preserved.
///
/// `--regenerate-key`: rotate the recovery key. User authenticates with
/// the current passphrase. Joy unwraps the seed, generates a new
/// recovery key, re-wraps the seed under the new recovery KEK, leaves
/// the passphrase wrap untouched. Old recovery key becomes useless.
fn run_recover(args: RecoverArgs) -> Result<()> {
    if !args.recovery_key && !args.regenerate_key {
        anyhow::bail!(
            "specify --recovery-key (passphrase loss) or --regenerate-key (rotate recovery key)"
        );
    }

    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;
    let mut project = store::load_project(&root)?;

    let acting = joy_core::identity::acting_human_key(&root)?;
    let member = project
        .member_by_key(&acting)
        .ok_or_else(|| anyhow::anyhow!("{} is not a registered project member", acting))?;
    let salt_hex = member
        .kdf_nonce
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Authentication not initialized for {}.", acting))?;
    let salt = Salt::from_hex(salt_hex)?;

    if args.recovery_key {
        let wrap_recovery_hex = member.seed_wrap_recovery.as_ref().ok_or_else(|| {
            anyhow::anyhow!(
                "{} has no recovery wrap. The legacy auth schema needs `joy auth` once first \
                 to migrate, which also reveals the recovery key.",
                acting
            )
        })?;

        let recovery_str = match args.recovery.as_deref() {
            Some(s) => s.to_string(),
            None => rpassword::prompt_password("Recovery key: ")?,
        };
        let recovery = seed_mod::RecoveryKey::from_user_input(&recovery_str)?;
        let seed = seed_mod::unwrap_seed_with_recovery(wrap_recovery_hex, &recovery, &salt)?;

        let new_pass = read_new_passphrase(args.new_passphrase.as_deref(), "New passphrase: ")?;
        accept_passphrase(&new_pass)?;
        if args.new_passphrase.is_none() {
            let confirm = crate::passphrase_meter::confirm("Confirm:        ")?;
            if confirm != new_pass {
                anyhow::bail!("passphrases do not match");
            }
        }

        let new_wrap_passphrase = seed_mod::wrap_seed_with_passphrase(&seed, &new_pass, &salt)?;
        let m = project.member_by_key_mut(&acting).unwrap();
        m.seed_wrap = Some(new_wrap_passphrase);
        store::save_project(&root, &project)?;

        let project_id = session::project_id(&root)?;
        let _ = session::remove_session(&project_id, &acting);

        println!(
            "Recovery successful. Passphrase reset for {}.",
            color::user(&acting)
        );
        println!(
            "Run `joy auth` with the new passphrase to start a session. The recovery key remains valid."
        );
        joy_core::git_ops::auto_git_post_command(&root, "auth recover --recovery-key", &acting);
    } else {
        // --regenerate-key: rotate the recovery wrap.
        let wrap_passphrase_hex = member.seed_wrap.as_ref().ok_or_else(|| {
            anyhow::anyhow!(
                "{} has no passphrase wrap. The legacy auth schema needs `joy auth` once first.",
                acting
            )
        })?;

        let passphrase = read_passphrase("Passphrase: ")?;
        let seed = seed_mod::unwrap_seed_with_passphrase(wrap_passphrase_hex, &passphrase, &salt)?;

        let new_recovery = seed_mod::RecoveryKey::generate();
        let new_wrap_recovery = seed_mod::wrap_seed_with_recovery(&seed, &new_recovery, &salt)?;
        let m = project.member_by_key_mut(&acting).unwrap();
        m.seed_wrap_recovery = Some(new_wrap_recovery);
        store::save_project(&root, &project)?;

        println!("Recovery key rotated for {}.", color::user(&acting));
        println!();
        println!("NEW RECOVERY KEY (write this down now, it is shown only once):");
        println!();
        println!("    {}", new_recovery.to_display_string());
        println!();
        println!("The previous recovery key is now invalid.");
        joy_core::git_ops::auto_git_post_command(&root, "auth recover --regenerate-key", &acting);
    }

    Ok(())
}

/// `joy auth --otp <code> --passphrase <new>` - redeem a one-time password
/// and set the member's passphrase (JOY-0072). First-time onboarding for
/// a newly-added human member.
///
/// If the redeeming member has manage capability and the founder entry
/// currently has no attestation, reverse-attests the founder with the
/// redeemer's fresh identity key (JOY-00FD-93). Closes the attestation
/// chain implicitly, without CLI output.
fn run_auth_otp(otp: &str, user_flag: Option<&str>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;

    // Who redeems is the host's answer, not git config's. When
    // nothing here names a member, the OTP still does: it is an identity
    // proof of its own (JOY-0257-FC), so an unresolvable name is no reason
    // to refuse before the redemption was even tried.
    let project = store::load_project(&root)?;
    let member = joy_core::identity::acting_member(&root, &project, user_flag).ok();

    // The redemption itself (verify the OTP, derive and apply the wrapped
    // seed, close the founder attestation, open a session) lives in joy-core
    // so the desktop app runs the exact same flow instead of shelling out or
    // re-implementing it; only the I/O below is the CLI's.
    let passphrase = read_chosen_passphrase("Choose passphrase: ")?;
    // What opens the team chats for the invitation, asked before the
    // redemption spends it (JOY-02F0-B6).
    let invitation = joy_core::auth::enroll::invitation_seed(&project, otp);
    let outcome =
        joy_core::auth::enroll::redeem_with_passphrase(&root, otp, &passphrase, member.as_deref())?;
    // The team chats are sealed for the key the member holds from now
    // on, so they read them at once and nobody has to write first. The
    // member is enrolled either way: a chat store that cannot be written
    // is said, and is no reason to call the redemption failed.
    if let Some(seed) = invitation {
        if let Err(e) = joy_chat_store::chat_store::seal_for_current_members(&root, &seed) {
            eprintln!("Warning: the team chats could not be opened for you yet: {e}");
        }
    }

    println!("Authentication initialized for {}.", outcome.member_key);
    println!("Public key registered. Session active (24h).");
    println!();
    println!("RECOVERY KEY (write this down now, it is shown only once):");
    println!();
    println!("    {}", outcome.recovery_key.to_display_string());
    println!();
    println!(
        "Use it with `{joy} auth recover --recovery-key` if you ever forget",
        joy = crate::JOY
    );
    println!("your passphrase. Joy never stores the plaintext recovery key.");

    joy_core::git_ops::auto_git_post_command(&root, "auth otp", &outcome.member_key);

    Ok(())
}

/// `joy ai rotate <ai-member>` - rotate the (human, AI) delegation keypair (ADR-033).
///
/// Replaces the delegation keypair for the acting human and the given AI
/// member with a fresh one: generates a new Ed25519 pair, writes the
/// private half to local state (overwriting any prior file), updates
/// `project.yaml` with the new public key and a `rotated` timestamp in a
/// single commit. Any tokens signed by the prior keypair, and any sessions
/// bound to those tokens, become invalid (signature verification against
/// the new delegation public key will fail).
///
/// Precondition: a delegation entry exists in `project.yaml` for
/// `(acting human, member)`. For the initial delegation use
/// `joy auth token add`, not rotate.
pub fn run_ai_rotate(member: &str) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = store::find_project_root(&cwd).ok_or(joy_core::error::JoyError::NotInitialized)?;

    let project = store::load_project(&root)?;
    let acting = joy_core::identity::acting_human_key(&root)?;

    if !project.is_ai(member) {
        anyhow::bail!(not_an_ai_member(member));
    }
    if !project.has_member_key(member) {
        anyhow::bail!(
            "{} is not a registered project member.",
            joy_core::member_ref::resolve_str(member)
        );
    }

    crate::auth_gate::enforce_at(&root, &joy_core::guard::Action::ManageProject, "project")?;

    let human = project.member_by_key(&acting).ok_or_else(|| {
        anyhow::anyhow!(
            "{} is not a registered project member.",
            joy_core::member_ref::resolve_str(&acting)
        )
    })?;
    if human.verify_key.is_none() {
        anyhow::bail!(
            "Authentication not initialized for {}. Run `joy auth init`.",
            joy_core::member_ref::resolve_str(&acting)
        );
    }

    // Rotation requires an existing delegation. Bootstrap (first-time
    // setup) goes through `joy auth token add`, where project.yaml writes
    // happen lazily on the very first issuance.
    if human.delegation_to(member).is_none() {
        anyhow::bail!(
            "No delegation for {m} is recorded in project.yaml under {acting}. \
             Rotation replaces an existing keypair; to create the initial \
             delegation, run `joy auth token add {m}` instead.",
            m = member
        );
    }

    let passphrase = read_passphrase("Passphrase: ")?;
    let unlocked = joy_core::auth::unlock_identity(human, &passphrase)?;
    let identity_seed = unlocked.seed;

    // Rotation rewrites the per-(operator, AI) delegation salt; the
    // privkey is then re-derivable from the operator's passphrase plus
    // the new salt at every issuance. No on-disk persistence.
    let project_id = session::project_id(&root)?;
    let new_salt = generate_salt();
    let new_seed =
        delegation::derive_delegation_seed(&identity_seed, &new_salt, &project_id, member);
    let new_kp = IdentityKeypair::from_seed(&new_seed);

    // Update project.yaml: new delegation_verifier + new delegation_salt +
    // rotated timestamp. Single write; the old keypair is unreachable after
    // this point. Legacy entries (no delegation_salt under ADR-033 §1) gain
    // the salt here, which unblocks future multi-machine bootstrap on
    // every machine downstream.
    let mut project_mut = store::load_project(&root)?;
    let entry = project_mut
        .member_by_key_mut(&acting)
        .and_then(|m| m.delegation_to_mut(member))
        .expect("delegation entry exists -- validated above");
    entry.delegation_verifier = new_kp.public_key().to_hex();
    entry.delegation_salt = Some(new_salt.to_hex());
    entry.rotated = Some(Utc::now());
    store::save_project(&root, &project_mut)?;

    // Clear any local session file for the AI member. If the AI runs on a
    // different machine this is a no-op; if it shares the machine, the
    // stale session file would fail signature verification on next use
    // anyway - removing it makes the local state visibly consistent.
    let _ = session::remove_session(&project_id, member);

    println!("Rotated delegation for {member}.");
    println!();
    println!("Any prior tokens and any sessions bound to them are invalidated.");
    println!(
        "Issue a fresh token with `{joy} auth token add {member}`.",
        joy = crate::JOY
    );

    joy_core::git_ops::auto_git_post_command(&root, &format!("ai rotate {}", member), &acting);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An AI member is known by its name and a person by an address: the
    /// refusal says that, and asks for no prefix (JOY-02D1-21).
    #[test]
    fn the_refusal_says_what_an_ai_member_is_known_by() {
        let refusal = not_an_ai_member("dev@example.com");
        assert_eq!(
            refusal,
            "dev@example.com is not an AI member: an AI member is known by its name, \
             for example claude, and a person by an address"
        );
        assert!(!refusal.contains("must start with"), "{refusal}");
    }
}
