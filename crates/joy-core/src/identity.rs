// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Identity resolution for Joy CLI operations, in this order:
//! 0. `--user <address>` of this call, carried as `JOY_USER`: acts as that
//!    member, nothing is remembered, unproven like git config (the guard asks
//!    for the passphrase where it must). `joy auth --user` is the one command
//!    where the name makes a session.
//! 1. The delegation session in `JOY_SESSION`.
//! 2. The live human session of this project bound to this terminal, verified
//!    against that member's key in `project.yaml`. One per project and device,
//!    the one the last `joy auth` made.
//! 3. `git config user.email` of the repository (`--local`).
//! 4. `git config user.email` global. One git2 read answers 3 and 4: it tries
//!    local before global before system (see
//!    [`crate::vcs::forge::user_identity`]).
//! 5. The account the forge tool for the remote's host reports (`gh`, `glab`,
//!    `tea`), matched by an address its own API vouches for.
//!
//! Steps 3 and 4 are held against `project.yaml` through
//! [`crate::privacy::member_key_for_email`]; step 5 through
//! [`crate::privacy::member_key_for_any`], since a forge account can vouch for
//! several addresses. A match is the member. A session is a passphrase
//! signature bound to a terminal, gone after 24 hours. [`acting_member`]
//! differs in one way, see its doc.
//!
//! A machine that answers none of these is not guessed at:
//! [`acting_member_key`] and [`acting_human_key`] answer
//! [`JoyError::UnknownActingMember`], which names the remedies (`joy auth`, or
//! `--user` with the passphrase). A read-only command keeps working with an
//! EMPTY member.
//!
//! AI members authenticate via `joy auth --token`, which creates a session.
//! There is no self-declared identity override.

use std::path::Path;

use crate::error::JoyError;
use crate::member_ref::MemberRef;
use crate::model::project::{is_ai_member, Project};
use crate::store;
use crate::vcs::Vcs;

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    /// The acting member. Resolves to name/e-mail on display and in `--json`;
    /// the raw at-rest value is the e-mail (open) or an opaque id (anonymous).
    pub member: MemberRef,
    /// If the member is an AI, the human who delegated the action.
    pub delegated_by: Option<MemberRef>,
    /// Whether this identity was cryptographically authenticated (session or token).
    pub authenticated: bool,
    /// For an AI member: what its token says the delegator allows it (see
    /// [`crate::auth::grants`]). `None` for a person, and for an AI whose token
    /// carries no grant.
    pub grant: Option<String>,
    /// For an AI member whose token is for one job: that job. The guard lets it
    /// write the job and the items it names, nothing else. `None` for everybody
    /// else.
    pub job: Option<String>,
}

impl Identity {
    /// A person, or an AI member without a grant of its delegator's own.
    pub fn new(
        member: impl Into<MemberRef>,
        delegated_by: Option<MemberRef>,
        authenticated: bool,
    ) -> Self {
        Identity {
            member: member.into(),
            delegated_by,
            authenticated,
            grant: None,
            job: None,
        }
    }
}

impl Identity {
    /// The person behind this identity: the member itself, or for an AI member
    /// the person it acts for.
    pub fn person(&self) -> &MemberRef {
        self.delegated_by.as_ref().unwrap_or(&self.member)
    }

    /// Returns `"member"` or `"member delegated-by:human"`. Written to the
    /// event log and item `created_by` / `updated_by`, so it carries the raw id
    /// ([`MemberRef::id`]), never the resolved value.
    pub fn log_user(&self) -> String {
        match &self.delegated_by {
            Some(human) => format!("{} delegated-by:{}", self.member.id(), human.id()),
            None => self.member.id().to_string(),
        }
    }
}

/// Resolve the acting identity for the current operation. Priority:
/// 0. `JOY_USER`, the global `--user` of this call ([`named_user`]);
///    unauthenticated, nothing remembered
/// 1. JOY_SESSION, the ephemeral-key-bound AI session handle
/// 2. The live human session bound to this terminal, verified against the
///    member's key ([`member_key_from_session`]); authenticated
/// 3. `git config user.email`, repository then global, one read
///    ([`member_key_from_git_config`])
/// 4. The forge account for the remote's host
///    ([`member_key_from_forge_account`])
/// 5. Fallback: that key, unauthenticated
///
/// Steps 3 and 4 here are the module doc's steps 3 to 5. Where nothing answers
/// the member is EMPTY: [`acting_member_key`] and [`acting_human_key`] turn
/// that into [`JoyError::UnknownActingMember`], a read-only command keeps
/// working. The prefill a person is OFFERED lives in [`git_config_prefill`].
pub fn resolve_identity(root: &Path) -> Result<Identity, JoyError> {
    let project = load_project_optional(root);
    let project_id = crate::auth::session::project_id(root).ok();

    // 0. The name on this call (`--user`, as JOY_USER): acts as that member,
    //    nothing is remembered, unproven like git config (the guard asks for
    //    the passphrase where it must). Held against the member map like a git
    //    config address, so an anonymous project answers with its opaque key.
    if let Some(named) = named_user() {
        let member = project
            .as_ref()
            .and_then(|p| crate::privacy::member_key_for_email_or_forge(p, root, &named, None))
            .unwrap_or(named);
        return Ok(Identity {
            member: member.into(),
            delegated_by: None,
            authenticated: false,
            grant: None,
            job: None,
        });
    }

    // 1. JOY_SESSION carries the ephemeral private key bound to the session;
    //    its public key must match `session_public_key` in the session file, so
    //    a sibling terminal cannot reuse a session file it can read.
    //
    // A process that carries the variable is an AI's even if the session behind
    // it is gone. It never falls back to a person's session (step 2): an
    // expired, rotated or file-less delegation would turn the agent into the
    // signed-in person, authenticated and with their chat seed. It goes on
    // unproven, like git config, and the guard refuses what needs proof.
    let ai_session_env = std::env::var("JOY_SESSION").ok().filter(|s| !s.is_empty());
    let carries_ai_session = ai_session_env.is_some();
    let mut said_why = false;
    if let Some(env_value) = ai_session_env {
        if let Some((sid, ephemeral_private, delegation_private)) =
            crate::auth::session::parse_session_env_full(&env_value)
        {
            if let Ok(Some(sess)) = crate::auth::session::load_session_by_id(&sid) {
                if sess.claims.expires > chrono::Utc::now() && is_ai_member(&sess.claims.member) {
                    let session_matches_project = project_id
                        .as_ref()
                        .map(|pid| sess.claims.project_id == *pid)
                        .unwrap_or(false);
                    if session_matches_project {
                        if let Some(ref project) = project {
                            if project.has_member_key(&sess.claims.member)
                                && ephemeral_public_matches(&sess, &ephemeral_private)
                            {
                                // Every AI session is redeemed from a
                                // delegation token.
                                if let Some(reason) = token_session_rejection(
                                    project,
                                    &sess,
                                    delegation_private.as_ref(),
                                ) {
                                    // A token-redeemed AI session must still
                                    // trace to a LIVE delegation:
                                    // `delegation_key` (the verifier bound at
                                    // redemption) must still be carried by some
                                    // member's ai_delegations, else the session
                                    // is dead now, not at its TTL. A session
                                    // carrying the delegation private key
                                    // (crypt scope) must also derive that
                                    // verifier, so a session file anyone with
                                    // state-dir write could author is not
                                    // enough. Emit a hint and fall through
                                    // unauthenticated, as the job and
                                    // cross-project paths do.
                                    hint_once(&reason);
                                    said_why = true;
                                } else {
                                    return Ok(Identity {
                                        member: sess.claims.member.clone().into(),
                                        // The delegating operator is recorded in
                                        // the signed session claims at redemption;
                                        // the binding check above guarantees the
                                        // claim exists on every accepted session,
                                        // so there is nothing to fall back to.
                                        delegated_by: sess
                                            .claims
                                            .delegated_by
                                            .clone()
                                            .map(Into::into),
                                        authenticated: true,
                                        grant: sess.claims.grant.clone(),
                                        job: sess.claims.job.clone(),
                                    });
                                }
                            }
                        }
                    } else if let Some(ref current_pid) = project_id {
                        // JOY_SESSION is a live AI session of a different
                        // project. Falling back silently to git config or the
                        // forge account would make the guard denial name the
                        // human instead of the AI. Emit a one-line stderr hint
                        // and continue with the fallback so read-only commands
                        // work.
                        hint_once(&cross_project_session_warning(
                            &sess.claims.project_id,
                            &sess.claims.member,
                            current_pid,
                        ));
                        said_why = true;
                    }
                }
            }
        }
        if !said_why {
            hint_once(DEAD_AI_SESSION);
        }
    }

    // 2. The person signed in at this terminal, asked before git config: a
    //    typed passphrase outranks a config address. Never for a process that
    //    carries JOY_SESSION (step 1).
    if let Some(p) = project.as_ref().filter(|_| !carries_ai_session) {
        if let Some(member) = member_key_from_session(p) {
            return Ok(Identity {
                member: member.into(),
                delegated_by: None,
                authenticated: true,
                grant: None,
                job: None,
            });
        }
    }

    // 3 and 4. git config, then the forge account, only now: a session already
    // returned above, so no config file is read and no plugin spawned for it.
    // `member_key_from_git_config` answers repository and global in one git2
    // read; the forge account is asked only when that read names nobody the
    // project knows.
    let member_key = project
        .as_ref()
        .and_then(|p| {
            member_key_from_git_config(root, p).or_else(|| member_key_from_forge_account(root, p))
        })
        .unwrap_or_default();

    // 5. Fallback: the resolved key, not authenticated (a live session would
    //    have answered at step 2). Empty when nothing answered: a fresh clone,
    //    a second machine, or an address the project does not know. Callers
    //    that need a name say so; a read-only command works with no member.
    Ok(Identity {
        member: member_key.into(),
        delegated_by: None,
        authenticated: false,
        grant: None,
        job: None,
    })
}

/// Step 2 of [`resolve_identity`]'s order: the person signed in at this
/// terminal, without knowing their name in advance.
///
/// A session file of this project counts when it names a human (an AI
/// authenticates through `JOY_SESSION` alone), has not expired, was made at
/// this terminal (`None == None` for CI, test harnesses and AI tools), names a
/// known member, and carries that member's own signature over the claims, so a
/// file anyone with state-dir write could author names nobody. The newest such
/// session wins.
fn member_key_from_session(project: &Project) -> Option<String> {
    let project_id = crate::auth::session::project_id_of(project);
    let tty = crate::auth::session::current_tty();
    let now = chrono::Utc::now();
    let sessions = crate::auth::session::list_project_sessions(&project_id).ok()?;
    // A session of this terminal that ran out is said ONCE and then removed, so
    // the person learns why the next command asks again (or why they act
    // unproven).
    for ended in sessions.iter().filter(|sess| {
        !is_ai_member(&sess.claims.member) && sess.claims.expires <= now && sess.claims.tty == tty
    }) {
        hint_once(SESSION_ENDED);
        let _ = crate::auth::session::remove_session(&project_id, &ended.claims.member);
    }
    sessions
        .into_iter()
        .filter(|sess| !is_ai_member(&sess.claims.member))
        .filter(|sess| sess.claims.expires > now && sess.claims.tty == tty)
        .find(|sess| {
            let Some(member) = project.member_by_key(&sess.claims.member) else {
                return false;
            };
            let Some(pk_hex) = member.verify_key.as_ref() else {
                return false;
            };
            let Ok(pk) = crate::auth::PublicKey::from_hex(pk_hex) else {
                return false;
            };
            crate::auth::session::validate_session(sess, &pk, &project_id).is_ok()
        })
        .map(|sess| sess.claims.member)
}

/// Steps 3 and 4: the repository's `user.email`, then the global one. One read
/// through the repository's git2 `Config` answers both, since it layers local
/// before global before system ([`crate::vcs::forge::user_identity`]).
fn member_key_from_git_config(root: &Path, project: &Project) -> Option<String> {
    let (_, email) = crate::vcs::forge::user_identity(root);
    crate::privacy::member_key_for_email(project, &email?)
}

/// Step 5, the last: the account the forge tool for the current remote's host
/// reports, matched by an address its own API vouches for. Asked only when no
/// git config named a member: a forge login is a credential to ONE host, never
/// a project wide identity.
///
/// `None` when: no remote, no connector claims the host, the connector answers
/// `known: false`, or none of the addresses it vouches for
/// (`ForgeIdentity::emails`) is a member or a member key the account owns (a
/// project founded under an alias). Both directions are the login path's
/// ([`crate::privacy::member_key_for_email_or_forge`],
/// [`crate::privacy::member_key_owned_by`]); joy-core holds no forge knowledge,
/// the plugin judges.
fn member_key_from_forge_account(root: &Path, project: &Project) -> Option<String> {
    // With an address in git config that named no member, the login path's
    // function does the whole job: direction one (the account's own addresses)
    // and direction two (a project keyed by an alias the account owns), with
    // its cache.
    let (_, email) = crate::vcs::forge::user_identity(root);
    if let Some(email) = email.filter(|e| !e.trim().is_empty()) {
        return crate::privacy::member_key_for_email_or_forge(project, root, &email, None);
    }
    // No git config at all: the same two directions, without an address
    // to cache under.
    let (spec, ctx, forge) = responsible_forge(root, project)?;
    let acting = crate::forge_plugins::identity(spec, forge.as_ref(), &ctx)?;
    crate::privacy::member_key_for_any(project, &acting.emails)
        .or_else(|| crate::privacy::member_key_owned_by(project, spec, &ctx, &acting))
}

/// The connector that answers for this project's remotes, with the
/// context it is asked in and the forge it is asked about: the `forge:`
/// override, else the claims round. `None` when there is no remote or no connector claims one.
fn responsible_forge(
    root: &Path,
    project: &Project,
) -> Option<(
    &'static crate::forge_plugins::ForgePluginSpec,
    crate::forge_plugins::CallContext,
    Option<crate::forge_plugins::Target>,
)> {
    let remotes = crate::vcs::default_vcs()
        .all_remotes(root)
        .unwrap_or_default();
    let ctx = crate::forge_plugins::CallContext::in_project(root);
    let spec = crate::forge_plugins::responsible_plugin(project.forge.as_deref(), &ctx, &remotes)?;
    let forge = crate::forge_plugins::acting_target(spec, &ctx, &remotes);
    Some((spec, ctx, forge))
}

/// What this machine offers as an identity for the project, whether or not any
/// of it is a member. A person whom the project does not know reads it to learn
/// which addresses joy tried, or that it found none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundIdentity {
    /// The git `user.email` first, then the addresses the forge account
    /// vouches for, without duplicates, in the order they are tried.
    pub addresses: Vec<String>,
    /// The forge that answers for the project's remotes; `None` when no
    /// remote is configured or no connector claims one.
    pub forge: Option<FoundForge>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundForge {
    /// The forge's name as a person writes it (`GitHub`, `GitLab`, `Gitea`).
    pub name: String,
    /// The account signed in there; `None` when nobody is, or the
    /// connector could not be asked.
    pub login: Option<String>,
    /// The forge's own command line tool a person signs in with (`gh`,
    /// `glab`, `tea`), as the connector names it.
    pub tool: Option<String>,
}

/// [`resolve_identity`]'s steps 3 to 5 read for what they offer instead of for
/// a member. A connector that answers `known: false` still names its forge and
/// tool; one that fails names its forge only.
pub fn found_identity(root: &Path, project: &Project) -> FoundIdentity {
    let mut addresses: Vec<String> = Vec::new();
    let mut add = |address: &str| {
        let address = address.trim();
        if !address.is_empty() && !addresses.iter().any(|a| a.eq_ignore_ascii_case(address)) {
            addresses.push(address.to_string());
        }
    };
    let (_, email) = crate::vcs::forge::user_identity(root);
    if let Some(email) = email.as_deref() {
        add(email);
    }
    let forge = responsible_forge(root, project).map(|(spec, ctx, forge)| {
        let answer = crate::forge_plugins::identity_full(spec, forge.as_ref(), &ctx).ok();
        let (login, tool) = match answer {
            Some(identity) => {
                let tool = identity.cli.filter(|cli| !cli.trim().is_empty());
                if !identity.known {
                    (None, tool)
                } else {
                    identity.emails.iter().for_each(|e| add(e));
                    (identity.login.filter(|l| !l.trim().is_empty()), tool)
                }
            }
            None => (None, None),
        };
        FoundForge {
            name: spec.display.to_string(),
            login,
            tool,
        }
    });
    FoundIdentity { addresses, forge }
}

/// What an AI reads when the session in `JOY_SESSION` does not stand and
/// nothing more specific was said: it expired, its file is gone, or the value
/// is not a session.
const DEAD_AI_SESSION: &str =
    "JOY_SESSION is no longer valid: redeem a fresh token (joy auth --token <TOKEN>)";

/// What a person reads once when the session they made at this terminal
/// has run out.
const SESSION_ENDED: &str = "Your joy session here has ended: sign in again with `joy auth`";

/// Print one identity hint to stderr, at most once per process:
/// [`resolve_identity`] runs more than once per command, so the same hint would
/// otherwise print twice.
fn hint_once(hint: &str) {
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    static PRINTED: Mutex<Option<BTreeSet<String>>> = Mutex::new(None);
    let Ok(mut printed) = PRINTED.lock() else {
        eprintln!("{hint}");
        return;
    };
    if printed
        .get_or_insert_with(BTreeSet::new)
        .insert(hint.to_string())
    {
        eprintln!("{hint}");
    }
}

/// The at-rest member key the current command acts as. Every joy-cli command
/// that needs to know who acts asks this, so the order lives in one place
/// ([`resolve_identity`]: delegation session, session of this terminal, git
/// config, forge account).
///
/// A key of the member map, never an address: an anonymous project answers with
/// its opaque `m-<hex>` id, so no cleartext address reaches project.yaml, a
/// session file or a commit trailer.
///
/// [`JoyError::UnknownActingMember`] when nothing answers. The auth commands
/// ask [`acting_member`] instead, which never reads a session. Under a
/// delegation session this is the AI member; a command that needs the human
/// BEHIND the action (every one that unwraps a passphrase identity) asks
/// [`acting_human_key`].
pub fn acting_member_key(root: &Path) -> Result<String, JoyError> {
    let member = resolve_identity(root)?.member.id().to_string();
    if member.trim().is_empty() {
        return Err(JoyError::UnknownActingMember);
    }
    Ok(member)
}

/// The at-rest key of the HUMAN the command acts for: [`acting_member_key`] for
/// a person, the delegating operator under a delegation session, never the AI.
/// Every command that needs a passphrase, seed or wrap asks this, since an AI
/// member has no `kdf_nonce` or `seed_wrap`. The operator is the `delegated_by`
/// claim signed at redemption, never guessed.
///
/// [`JoyError::UnknownActingMember`] when nothing answers, and when a session
/// names an AI without an operator.
pub fn acting_human_key(root: &Path) -> Result<String, JoyError> {
    let identity = resolve_identity(root)?;
    let member = identity.member.id().to_string();
    if !is_ai_member(&member) {
        if member.trim().is_empty() {
            return Err(JoyError::UnknownActingMember);
        }
        return Ok(member);
    }
    let operator = identity
        .delegated_by
        .map(|human| human.id().to_string())
        .filter(|human| !human.trim().is_empty())
        .ok_or(JoyError::UnknownActingMember)?;
    // The claim holds the at-rest key (anonymous mode, app-issued tokens) or an
    // address a person typed (`joy auth token add --user`); answer with the key
    // in both cases.
    let key = load_project_optional(root).and_then(|project| {
        project
            .has_member_key(&operator)
            .then(|| operator.clone())
            .or_else(|| crate::privacy::member_key_for_email(&project, &operator))
    });
    Ok(key.unwrap_or(operator))
}

/// Whether this process carries an AI member's session, be it alive or not.
pub fn carries_ai_session() -> bool {
    std::env::var_os("JOY_SESSION").is_some_and(|session| !session.is_empty())
}

/// The name given to this very call: the global `--user <address>`, which the
/// command line carries as `JOY_USER`. Empty and whitespace count as absent.
pub fn named_user() -> Option<String> {
    std::env::var("JOY_USER")
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

/// The address joy OFFERS a person who is asked who they are: git config
/// `user.email`, empty treated as absent. Reads the CURRENT DIRECTORY's config,
/// not `root`'s, because interactive prompts already run at the project root. A
/// prefill only; [`resolve_identity`] does not call it.
pub fn git_config_prefill() -> Option<String> {
    crate::vcs::default_vcs()
        .user_email()
        .ok()
        .map(|email| email.trim().to_string())
        .filter(|email| !email.is_empty())
}

/// The member a bare `joy auth`, `joy auth init` or `joy auth --otp` acts as
/// before anybody typed a name: an explicit name (`named`, else `--user`, see
/// [`named_user`]), then this repository's git config (local before global),
/// then the forge account for the remote's host; the typed error when none
/// answers.
///
/// Never reads the session: `joy auth` MAKES the session, so a bare `joy auth`
/// signs in the person git config names and replaces whoever was signed in.
///
/// Hands back the raw candidate, unchecked against project.yaml (unlike
/// [`resolve_identity`]): callers ask before a member necessarily exists (`joy
/// auth init --user <address>`), or check right after, or add the forge-alias
/// fallback of [`crate::privacy::member_key_for_email_or_forge`]. The project
/// is never guessed from (e.g. "it has only one human"): the file travels with
/// every clone, so anyone cloning an unenrolled project could claim the guessed
/// member.
pub fn acting_member(
    root: &Path,
    project: &Project,
    named: Option<&str>,
) -> Result<String, JoyError> {
    if let Some(named) = named
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .or_else(named_user)
    {
        return Ok(named);
    }
    let (_, config_email) = crate::vcs::forge::user_identity(root);
    if let Some(email) = config_email.filter(|s| !s.trim().is_empty()) {
        return Ok(email);
    }
    forge_account_candidate(root, project).ok_or(JoyError::UnknownActingMember)
}

/// The last of [`acting_member`]'s sources: an address the forge account
/// vouches for, not yet checked against project.yaml (the caller does that).
/// Same plugin question as [`member_key_from_forge_account`], without its
/// validation, because the callers may not have a member yet.
fn forge_account_candidate(root: &Path, project: &Project) -> Option<String> {
    let (spec, ctx, forge) = responsible_forge(root, project)?;
    let acting = crate::forge_plugins::identity(spec, forge.as_ref(), &ctx)?;
    acting.emails.first().cloned()
}

/// The signature a commit of `member` carries in THIS checkout. git config
/// supplies the display name only, and only when that name maps to this member;
/// everything else comes from the member id.
///
/// `member` may be an address rather than a key (`--user`, the desktop's mask,
/// enrolment). The project decides what is signed: in an anonymous project an
/// address is signed as its opaque id.
pub fn commit_signature(root: &Path, member: &str) -> Result<(String, String), JoyError> {
    let project = load_project_optional(root);
    // The at-rest key of the acting member, so the name check below
    // compares like with like whatever the caller was holding.
    let key = project.as_ref().and_then(|p| {
        p.member_by_key(member)
            .is_some()
            .then(|| member.to_string())
            .or_else(|| crate::privacy::member_key_for_email(p, member))
    });
    let (config_name, config_email) = crate::vcs::forge::user_identity(root);
    let config_name = config_name.filter(|_| {
        config_name_belongs_to(
            project.as_ref(),
            key.as_deref(),
            member,
            config_email.as_deref(),
        )
    });
    crate::vcs::forge::member_signature(project.as_ref(), member, config_name.as_deref())
}

/// Whether this checkout's `user.name` may stand in as the display name of
/// `member`: only when a `user.email` in the SAME git config resolves to it. A
/// checkout configured for somebody else, an address the project cannot place,
/// or a `user.name` with NO `user.email` lends nothing.
fn config_name_belongs_to(
    project: Option<&Project>,
    key: Option<&str>,
    member: &str,
    config_email: Option<&str>,
) -> bool {
    match config_email {
        Some(email) => match (project, key) {
            (Some(p), Some(key)) => {
                crate::privacy::member_key_for_email(p, email).as_deref() == Some(key)
            }
            _ => email == member,
        },
        None => false,
    }
}

/// The signature fields the member acting in `root` commits with, for a caller
/// that holds no identity of its own: [`resolve_identity`]'s answer (delegation
/// session, git config, forge account). A project founded without a git config
/// is still committable through `--user`, a delegation session or a forge
/// login.
pub fn acting_signature(root: &Path) -> Result<(String, String), JoyError> {
    let member = resolve_identity(root)?.member.id().to_string();
    commit_signature(root, &member)
}

pub fn has_ai_members(root: &Path) -> bool {
    let project = load_project_optional(root);
    match project {
        Some(p) => p
            .member_values()
            .any(|m| m.kind == crate::model::project::MemberKind::Ai),
        None => false,
    }
}

/// Reject a token-redeemed AI session that does not trace to a live delegation
/// (`Some(reason)`), else `None`. Checks on `claims.delegation_key`, the
/// delegation_verifier the session was bound to:
/// 1. present: every AI session is redeemed from a delegation token and carries
///    it, so one without was written by something that must not mint sessions.
/// 2. some member's `ai_delegations[<ai>]` still carries that verifier.
///    Rotating the delegation (`joy auth delegation rotate`) or removing the
///    delegating member drops it, so a revoked session dies at the next
///    command, not at its TTL.
/// 3. when `JOY_SESSION` carries the delegation private key (crypt scope), it
///    must derive the verifier: proof of possession, which a session file alone
///    (writable by anyone with state-dir access) is not.
pub fn token_session_rejection(
    project: &Project,
    sess: &crate::auth::session::SessionToken,
    delegation_private: Option<&[u8; 32]>,
) -> Option<String> {
    let Some(verifier) = sess.claims.delegation_key.as_ref() else {
        return Some(format!(
            "the session for {} carries no delegation binding; redeem a fresh token              (joy auth --token <TOKEN>)",
            sess.claims.member
        ));
    };
    // Redemption records WHO delegates in the signed claims. A session without
    // it cannot name the person behind the AI, so it is not honored either.
    if sess.claims.delegated_by.is_none() {
        return Some(format!(
            "the session for {} names no delegating operator; redeem a fresh token",
            sess.claims.member
        ));
    }
    let registered = project.members().any(|(_, m)| {
        m.delegation_to(&sess.claims.member)
            .is_some_and(|d| &d.delegation_verifier == verifier)
    });
    if !registered {
        return Some(format!(
            "the delegation for {} was rotated or removed; this session is no longer valid \
             (ask the operator for a fresh token)",
            sess.claims.member
        ));
    }
    if let Some(seed) = delegation_private {
        let derived = crate::auth::IdentityKeypair::from_seed(seed)
            .public_key()
            .to_hex();
        if &derived != verifier {
            return Some(format!(
                "the session's delegation key does not match the registered delegation for {}",
                sess.claims.member
            ));
        }
    }
    None
}

fn cross_project_session_warning(
    session_project: &str,
    session_member: &str,
    current_project: &str,
) -> String {
    format!(
        "Warning: JOY_SESSION belongs to project {session_project} \
         (member {session_member}), but the current project is {current_project}. \
         Ask the human for a delegation in this project: \
         joy auth token add {session_member}"
    )
}

/// Verify that the private key bytes from JOY_SESSION derive to the public key
/// recorded in the session claims: the proof of possession for AI sessions.
fn ephemeral_public_matches(
    sess: &crate::auth::session::SessionToken,
    ephemeral_private: &[u8; 32],
) -> bool {
    let Some(ref stored_pk_hex) = sess.claims.session_public_key else {
        return false;
    };
    let kp = crate::auth::IdentityKeypair::from_seed(ephemeral_private);
    kp.public_key().to_hex() == *stored_pk_hex
}

fn load_project_optional(root: &Path) -> Option<Project> {
    store::load_project(root).ok()
}

#[allow(dead_code)]
fn validate_member(member: &str, project: &Option<Project>) -> Result<(), JoyError> {
    let Some(project) = project else {
        return Ok(());
    };
    if !project.has_members() {
        return Ok(());
    }
    if !project.has_member_key(member) {
        return Err(JoyError::Other(format!(
            "'{}' is not a registered project member. \
             Use `joy member add {}` to register.",
            member, member
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_log_user_simple() {
        let id = Identity {
            member: "alice@example.com".into(),
            delegated_by: None,
            authenticated: false,
            grant: None,
            job: None,
        };
        assert_eq!(id.log_user(), "alice@example.com");
    }

    #[test]
    fn identity_log_user_delegated() {
        let id = Identity {
            member: "claude".into(),
            delegated_by: Some("horst@joydev.com".into()),
            authenticated: false,
            grant: None,
            job: None,
        };
        assert_eq!(id.log_user(), "claude delegated-by:horst@joydev.com");
    }

    #[test]
    fn cross_project_warning_names_session_and_current_projects() {
        let msg = cross_project_session_warning("JOY", "claude", "JI");
        assert!(msg.contains("belongs to project JOY"));
        assert!(msg.contains("member claude"));
        assert!(msg.contains("current project is JI"));
        assert!(msg.contains("joy auth token add claude"));
    }
}
