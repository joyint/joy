// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `joy chat` -- the git-native chats on `refs/joy/chats` in the
//! terminal (JOY-01F3, JOY-0227-5E). Authors resolve through MemberRef
//! display (no-raw-ID rule). Every verb syncs the chat ref itself
//! (ADR JAPP-00DC-FC): reads fetch first so platform/app replies are
//! visible, writes persist locally first (truth in the repo) and then
//! fetch/merge/push in the same invocation -- no manual
//! `git push refs/joy/...` ever.

use anyhow::Result;

use crate::color;
use clap::{Args, Subcommand};

// No `Vcs` and no `contact::Failure` import is left here: this
// file's own stderr classifier went in favour of `contact::as_joy_error`, and
// the last `user_email()` call is off the `Vcs` trait. The
// test module below imports the `Failure` words it names itself.

#[derive(Args)]
pub struct ChatArgs {
    #[command(subcommand)]
    command: ChatCommand,
}

#[derive(Subcommand)]
enum ChatCommand {
    /// List chats, newest first
    #[command(alias = "list")]
    Ls {
        /// Also list chats you left or deleted that still exist.
        #[arg(long, short)]
        all: bool,
        /// Only chats with an @mention at me; LAST/UNREAD scope to those
        /// mentions (my mention inbox).
        #[arg(long)]
        mine: bool,
    },
    /// Show a chat's messages
    /// Show a chat's messages and mark it read (opening a chat is
    /// reading it, as in the apps); filters narrow what is shown
    Show {
        id: String,
        /// Only messages you have not read yet
        #[arg(long)]
        unread: bool,
        /// Only the last N messages
        #[arg(long, value_name = "N")]
        last: Option<usize>,
        /// Only messages newer than this: 30m, 2h, 3d
        #[arg(long, value_name = "AGE")]
        since: Option<String>,
    },
    /// Start a chat; --team for the whole project
    New {
        #[arg(required = true)]
        title: Vec<String>,
        /// A team chat for the whole project
        #[arg(long)]
        team: bool,
    },
    /// Send a message to a chat
    Send { id: String, text: Vec<String> },
    /// Add a member to a chat (re-adds someone who left)
    Add { id: String, member: String },
    /// Leave a chat (posts a notice; you can be re-added)
    Leave { id: String },
    /// Delete a chat for yourself, or for everyone with --for-all
    Delete {
        id: String,
        /// Freeze the chat for every participant (creator action)
        #[arg(long)]
        for_all: bool,
    },
    /// Rename a chat
    Rename { id: String, title: Vec<String> },
    /// Show read state: who has read the latest message and unread counts
    Info { id: String },
}

/// Who acts: the ONE identity resolution of joy-core, the same every
/// command uses (JOY-026E-0F). With a session (`--session`, JOY_SESSION)
/// that is the session's member, an AI delegated by a person; without
/// one it is the person at the terminal (git e-mail). Reading the git
/// e-mail directly here made a delegated AI post as the machine's owner.
fn acting_identity(root: &std::path::Path) -> Result<joy_core::identity::Identity> {
    joy_core::identity::resolve_identity(root)
        .map_err(|e| anyhow::anyhow!("cannot determine your identity: {e}"))
}

fn acting_member(root: &std::path::Path) -> Result<joy_core::member_ref::MemberRef> {
    Ok(acting_identity(root)?.member)
}

/// Sync `refs/joy/chats` with the project's remote (JOY-0227-5E): fetch
/// into the tracking ref, reconcile locally through joy-chat (adopt /
/// fast-forward / message-union merge), push when the local ref is
/// ahead.
///
/// The transfer runs through the git2 engine, like every other host's:
/// the CLI used to spawn `git fetch` and `git push` here, which
/// was the last git process on the chat write path and the one thing a
/// machine without a git binary could not do. The chat SEMANTICS were
/// never this file's - they live in `joy_chat_store::chat_ref` and every
/// host composes the same ones now.
///
/// NEVER fatal: a chat is committed locally before any network I/O, so a
/// failed sync only delays visibility. What the failure MEANS comes from
/// the engine's classifier and is said in the one vocabulary;
/// the four substring rules that used to read git's stderr here
/// are gone with the git process that wrote it.
fn chat_auth() -> joy_core::vcs::forge::Auth {
    // The machine's own credentials, for the host kind `cli_main`
    // decided. An agent under JOY_SESSION is `Delegated`, so
    // nothing below can raise a prompt.
    joy_core::vcs::forge::Auth::LocalAs(joy_core::host::process_host())
}

/// Whether this project has a forge a chat sync can reach at all. A
/// project without one is local only: chats stay local and nothing is
/// said about a forge that is not there.
///
/// The probe asks the question the transfer that follows really asks.
/// `chat_ref::sync_with_forge` and `forge::push_ref` contact the remote
/// `origin_or_first` picks, which is what
/// `forge::default_remote_name` names. This used to read
/// `sync.remote` (default `origin`) instead, the only reader of that key
/// in the product, and the two questions disagreed in both directions:
/// a project with `sync: {remote: upstream}` and both remotes
/// configured passed the probe and then pushed `refs/joy/chats` to
/// `origin`, a host the person never nominated, while a project whose
/// only remote is `upstream` skipped chat sync entirely although the
/// engine would have used `upstream`. The key is not honoured anywhere
/// now, and `model::config::SyncConfig` says so.
fn has_chat_remote(root: &std::path::Path) -> bool {
    joy_core::vcs::forge::default_remote_name(root).is_some()
}

/// Push-first delivery after a write (JOY-026C-34): the local chats ref
/// goes up as it is; a refusal (someone else pushed first) is the one
/// case that fetches, unites and pushes again. That whole decision is
/// `chat_ref::sync_with_forge`, which is what the desktop and the
/// platform run too.
fn deliver_ref(root: &std::path::Path) {
    if !has_chat_remote(root) {
        return;
    }
    if let Err(e) = joy_chat_store::chat_ref::sync_with_forge(root, &chat_auth()) {
        report_refusal(root, Way::Push, &e);
    }
}

/// Fetch, reconcile, and push back what the forge still lacks: what a
/// READ does before it shows anything (JOY-022A-4D).
fn sync_ref(root: &std::path::Path) {
    if !has_chat_remote(root) {
        return;
    }
    let auth = chat_auth();
    // A forge that does not have the chat ref yet is the normal first
    // sync: the engine answers `Ok(false)` for it and says nothing.
    let push_needed = match joy_chat_store::chat_ref::pull_from_forge(root, &auth) {
        Ok(needed) => needed,
        Err(e) => {
            report_refusal(root, Way::Fetch, &e);
            return;
        }
    };
    if !push_needed {
        return;
    }
    if let Err(e) = joy_core::vcs::forge::push_ref(root, &auth, joy_chat_store::chat_ref::CHATS_REF)
    {
        report_refusal(
            root,
            Way::Push,
            &joy_core::vcs::contact::as_joy_error("chats push", e),
        );
    }
}

/// Which way the refused transfer went. It no longer decides what the
/// failure MEANS - the engine's classifier reads the direction itself,
/// so the same HTTP status can mean two things there - it
/// decides only what this command says did not happen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    Fetch,
    Push,
}

impl Way {
    /// What did not happen, and what happens next; the two halves of
    /// the line this file has always printed.
    fn headline(self) -> &'static str {
        match self {
            Way::Fetch => "chats not fetched",
            Way::Push => "chat stays committed locally, push failed",
        }
    }

    fn tail(self) -> &'static str {
        match self {
            Way::Fetch => "local state shown, the next send or read retries",
            Way::Push => "the next send or read retries",
        }
    }
}

/// What a refused chat sync says, in the one vocabulary: the
/// state's sentence, the state WORD an agent reads, the ONE next step
/// (for `needs_sign_in` the door this CLI now has), and the
/// engine's detail line.
///
/// A sync is never this command's answer, so it never writes to stdout
/// and never changes the exit code.
fn report_refusal(root: &std::path::Path, way: Way, error: &joy_core::error::JoyError) {
    let host = crate::contact_report::host_of_checkout(root);
    crate::contact_report::Refusal::of(&host, error).say_aside(way.headline(), way.tail());
}

/// The @mention view of one chat for `me` (JOY-0226-27): when the newest
/// mention happened, computed once per row.
struct MentionInbox {
    last: Option<chrono::DateTime<chrono::Utc>>,
}

impl MentionInbox {
    /// Unread mentions at me: mention messages strictly after my
    /// effective read watermark.
    fn unread_mentions(&self, chat: &joy_chat::model::chat::Chat, me: &str) -> usize {
        let watermark = chat.effective_watermark(me);
        let me_key = [me.to_string()];
        chat.messages
            .iter()
            .filter(|m| !joy_chat::mentions::mentions(&m.text, &me_key).is_empty())
            .filter(|m| watermark.is_none_or(|w| m.at > w))
            .count()
    }
}

fn mention_inbox(chat: &joy_chat::model::chat::Chat, me: &str) -> MentionInbox {
    let me_key = [me.to_string()];
    let last = chat
        .messages
        .iter()
        .filter(|m| !joy_chat::mentions::mentions(&m.text, &me_key).is_empty())
        .map(|m| m.at)
        .max();
    MentionInbox { last }
}

/// `30m`, `2h`, `3d` into a duration (the ages `show --since` takes).
fn parse_age(age: &str) -> Result<chrono::Duration> {
    let age = age.trim();
    let (number, unit) = age.split_at(age.len().saturating_sub(1));
    let n: i64 = number
        .parse()
        .map_err(|_| anyhow::anyhow!("{age}: say an age like 30m, 2h or 3d"))?;
    Ok(match unit {
        "m" => chrono::Duration::minutes(n),
        "h" => chrono::Duration::hours(n),
        "d" => chrono::Duration::days(n),
        _ => anyhow::bail!("{age}: say an age like 30m, 2h or 3d"),
    })
}

/// The chat a person means (JOY-026B-E7): the opaque id, the joy id in
/// any spelling (`1`, `0001`, `1-AB`, `MPS-CHAT-0001`, full), or the
/// chat's name. A counter two chats share needs the suffix; a name two
/// chats share needs the id - both are said, never guessed. No chat is
/// conjured here: team chats exist only when someone creates one
/// (JOY-02F0-CE).
fn find_chat(root: &std::path::Path, id: &str) -> Result<joy_chat::model::chat::Chat> {
    use joy_core::short_id::{matches, parse_input};
    if let Some(chat) = joy_chat_store::chats::load_chat(root, id)? {
        return Ok(chat);
    }
    let chats = joy_chat_store::chats::load_chats(root)?;
    let prefix = joy_chat_store::chats::joy_id_prefix(root)?;
    let describe = |c: &joy_chat::model::chat::Chat| {
        format!(
            "{} ({})",
            c.joy_id.as_deref().unwrap_or(&c.id),
            c.title.as_deref().unwrap_or("untitled")
        )
    };
    if let Some(typed) = parse_input(&prefix, id) {
        let hits: Vec<_> = chats
            .iter()
            .filter(|c| {
                c.joy_id
                    .as_deref()
                    .is_some_and(|j| matches(&prefix, j, &typed))
            })
            .collect();
        match hits.len() {
            1 => return Ok(hits[0].clone()),
            0 => {}
            _ => anyhow::bail!(
                "{id} is ambiguous; say which: {}",
                hits.iter()
                    .map(|c| describe(c))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
    let wanted = id.trim();
    let named: Vec<_> = chats
        .iter()
        .filter(|c| {
            c.title
                .as_deref()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case(wanted))
        })
        .collect();
    match named.len() {
        1 => Ok(named[0].clone()),
        0 => anyhow::bail!("no chat with id or name {id}"),
        _ => anyhow::bail!(
            "{id} names {} chats; use the id: {}",
            named.len(),
            named
                .iter()
                .map(|c| describe(c))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The chat key this SESSION carries.
///
/// An AI acts with a token and never with a passphrase: its delegation
/// key rides in the session, and that key IS its identity, for chats as
/// for zones. Zone keys already worked this way; chats did not, so an AI
/// saw "No chats" in rooms it is a member of (JOY-023E-68). `--session`
/// is copied into the environment before any command runs, so reading it
/// here covers both ways of passing one.
fn session_chat_seed() -> Option<[u8; 32]> {
    let env_value = std::env::var("JOY_SESSION").ok()?;
    let (_sid, _ephemeral, delegation) =
        joy_core::auth::session::parse_session_env_full(&env_value)?;
    delegation
}

/// Reading or writing a sealed chat needs the caller's identity seed.
///
/// An AI brings its own in the delegation session. A person goes
/// through the auth gate like every other command: the session of this
/// terminal, else the passphrase (asked at a terminal, and the session
/// is made). A script with no passphrase and no terminal stays on the
/// quiet path, so a bare `joy init` project (no identity at all) keeps
/// working with no prompt, and `joy chat ls` in CI shows what it can.
fn establish_reader_seed(root: &std::path::Path) -> Result<()> {
    if let Some(seed) = session_chat_seed() {
        joy_chat_store::writer::set_seed(Some(seed));
        return Ok(());
    }
    let Ok(project) = joy_core::store::load_project(root) else {
        return Ok(());
    };
    let Ok(member_key) = joy_core::identity::acting_human_key(root) else {
        return Ok(());
    };
    let Some(member) = project.member_by_key(&member_key) else {
        return Ok(());
    };
    if member.verify_key.is_none() {
        return Ok(());
    }
    let signed_in = joy_core::identity::resolve_identity(root)
        .map(|id| id.authenticated)
        .unwrap_or(false);
    if !signed_in && !crate::auth_gate::passphrase_given() && !crate::prompt::is_interactive() {
        return Ok(());
    }
    let unlocked = crate::auth_gate::unlock(root, &project, &member_key)?;
    joy_chat_store::writer::set_seed(Some(unlocked.seed));
    Ok(())
}

pub fn run(args: ChatArgs) -> Result<()> {
    let root = joy_core::store::find_project_root(&std::env::current_dir()?)
        .ok_or_else(|| anyhow::anyhow!("not inside a Joy project"))?;
    // The listing asks for nothing it cannot use: it fetches first, and
    // only when a sealed chat is there does it go through the gate. A
    // project with no chat at all answered "Passphrase:" before it could
    // say "No chats.". Every other verb opens or writes a chat and needs
    // the seed at the door.
    let is_ls = matches!(args.command, ChatCommand::Ls { .. });
    if !is_ls {
        establish_reader_seed(&root)?;
    }
    // EVERY verb pulls first (JOY-022A-4D): reads see replies from the
    // platform and other members, and writes append on the ADOPTED
    // remote state — sealing under the chat's existing crypt epoch. A
    // write on an unmerged local ref would build the chat from scratch
    // and mint a parallel epoch other holders (notably the platform
    // custodian) have no slot for. Writes sync again after the persist
    // to push the appended ref (JOY-0227-5E).
    let is_read = matches!(
        args.command,
        ChatCommand::Ls { .. } | ChatCommand::Show { .. } | ChatCommand::Info { .. }
    );
    let started = std::time::Instant::now();
    let is_send = matches!(args.command, ChatCommand::Send { .. });
    // A read fetches first, so it shows the forge's state. A write does
    // NOT (JOY-026C-34): it appends locally and pushes; only a refused
    // push fetches, unites and pushes again - one contact per message in
    // the common case instead of three.
    if is_read {
        sync_ref(&root);
    }
    if is_ls && joy_chat_store::chat_store::any_sealed(&root) {
        establish_reader_seed(&root)?;
    }
    let is_show = matches!(args.command, ChatCommand::Show { .. });
    let result = run_command(&root, args.command);
    // a show moves the read marker, so it delivers like a write
    if result.is_ok() && (!is_read || is_show) {
        deliver_ref(&root);
    }
    if result.is_ok() && is_send {
        // what the person did, and how long the WHOLE of it took, the
        // push to the forge included - never the chat's title, which
        // read like a technology (JOY-026A-F2)
        println!("message sent ({} ms)", started.elapsed().as_millis());
    }
    result
}

/// The kind and participants of `chat new`: what the apps' "New chat"
/// opens (a personal, direct chat with the caller alone), or with
/// `--team` a team chat, which has no participants because it belongs to
/// the whole project.
fn new_chat_shape(
    team: bool,
    me: &joy_core::member_ref::MemberRef,
) -> (
    joy_chat::model::chat::ChatKind,
    Vec<joy_core::member_ref::MemberRef>,
) {
    if team {
        (joy_chat::model::chat::ChatKind::Team, Vec::new())
    } else {
        (joy_chat::model::chat::ChatKind::Direct, vec![me.clone()])
    }
}

fn run_command(root: &std::path::Path, command: ChatCommand) -> Result<()> {
    match command {
        ChatCommand::Ls { all, mine } => {
            let me = acting_member(root).ok();
            if mine && me.is_none() {
                anyhow::bail!("--mine needs an identity (run joy auth init or pass a passphrase)");
            }
            let chats = joy_chat_store::chats::load_chats(root)?;
            // Default: only chats you are a member of and have not deleted.
            // `--all` also shows chats you left or deleted that still exist.
            let rows: Vec<_> = chats
                .into_iter()
                .filter(|c| {
                    all || me
                        .as_ref()
                        .map(|me| joy_chat_store::chats::visible_to(c, me))
                        .unwrap_or(true)
                })
                .filter_map(|c| {
                    let inbox = me.as_ref().map(|me| mention_inbox(&c, me.id()));
                    if mine && inbox.as_ref().is_none_or(|i| i.last.is_none()) {
                        return None;
                    }
                    Some((c, inbox))
                })
                .collect();
            if rows.is_empty() {
                println!("{}", if mine { "No mentions." } else { "No chats." });
                return Ok(());
            }
            // The short form first (JOY-0274-A8): what people type and what
            // the apps' sidebar shows - the number, the suffix only where
            // two chats share it - then the full id.
            let prefix = joy_chat_store::chats::joy_id_prefix(root)?;
            let full_ids: Vec<&str> = rows
                .iter()
                .map(|(c, _)| c.joy_id.as_deref().unwrap_or(&c.id))
                .collect();
            let shorts: Vec<String> = joy_core::short_id::format_ids(&prefix, &full_ids)
                .into_iter()
                .zip(full_ids.iter())
                .map(|(short, full)| {
                    if full.starts_with(&prefix) {
                        short
                    } else {
                        (*full).to_string()
                    }
                })
                .collect();
            // The same table as `joy ls` (JOY-0275-63): separator, labelled
            // header, separator, rows with widths from the data and the
            // title cut to the terminal, separator, count.
            use crate::commands::ls::{display_width, pad_colored, truncate_title};
            let term_width = color::terminal_width();
            struct Row {
                short: String,
                full: String,
                updated: String,
                msgs: String,
                last: String,
                unread: String,
                title: String,
                left: bool,
            }
            let table: Vec<Row> = rows
                .into_iter()
                .zip(shorts)
                .map(|((c, inbox), short)| {
                    let left = me
                        .as_ref()
                        .map(|me| !joy_chat_store::chats::visible_to(&c, me))
                        .unwrap_or(false);
                    // UNREAD: with --mine only the unread mentions at me, else
                    // every message after my effective watermark (JOY-0226-27).
                    let unread = match (&me, &inbox) {
                        (Some(me), Some(inbox)) if mine => inbox.unread_mentions(&c, me.id()),
                        (Some(me), _) => c.unread_count(me.id()),
                        (None, _) => 0,
                    };
                    Row {
                        short,
                        full: c.joy_id.clone().unwrap_or_else(|| c.id.clone()),
                        updated: c.updated.format("%Y-%m-%d %H:%M").to_string(),
                        msgs: c.messages.len().to_string(),
                        last: inbox
                            .as_ref()
                            .and_then(|i| i.last)
                            .map(|at| at.format("%Y-%m-%d %H:%M").to_string())
                            .unwrap_or_else(|| "-".into()),
                        unread: if me.is_some() {
                            unread.to_string()
                        } else {
                            "-".into()
                        },
                        title: c.title.clone().unwrap_or_else(|| "-".into()),
                        left,
                    }
                })
                .collect();
            let width = |header: &str, f: &dyn Fn(&Row) -> &str| -> usize {
                table
                    .iter()
                    .map(|r| display_width(f(r)))
                    .max()
                    .unwrap_or(0)
                    .max(display_width(header))
            };
            let w_id = width("ID", &|r| &r.short);
            let w_full = width("FULL ID", &|r| &r.full);
            let w_upd = width("UPDATED", &|r| &r.updated);
            let w_msgs = width("MSGS", &|r| &r.msgs);
            let w_last = width("LAST@ME", &|r| &r.last);
            let w_unread = width("UNREAD", &|r| &r.unread);
            let fixed_width =
                w_id + 2 + w_full + 2 + w_upd + 2 + w_msgs + 2 + w_last + 2 + w_unread + 2;
            let min_title_width = 20;
            let title_width = if term_width > fixed_width {
                (term_width - fixed_width).max(min_title_width)
            } else {
                min_title_width
            };
            let sep_len = term_width.min(fixed_width + title_width);
            println!("{}", color::label(&"-".repeat(sep_len)));
            println!(
                "{}  {}  {}  {}  {}  {}  {}",
                pad_colored(&color::label("ID"), "ID", w_id),
                pad_colored(&color::label("FULL ID"), "FULL ID", w_full),
                pad_colored(&color::label("UPDATED"), "UPDATED", w_upd),
                pad_colored(&color::label("MSGS"), "MSGS", w_msgs),
                pad_colored(&color::label("LAST@ME"), "LAST@ME", w_last),
                pad_colored(&color::label("UNREAD"), "UNREAD", w_unread),
                color::label("TITLE"),
            );
            println!("{}", color::label(&"-".repeat(sep_len)));
            let count = table.len();
            for r in &table {
                let unread = if r.unread != "0" && r.unread != "-" {
                    color::info(&r.unread)
                } else {
                    r.unread.clone()
                };
                let title = truncate_title(&r.title, title_width);
                println!(
                    "{}  {}  {}  {}  {}  {}  {}{}",
                    pad_colored(&color::id(&r.short), &r.short, w_id),
                    pad_colored(&color::id(&r.full), &r.full, w_full),
                    pad_colored(&r.updated, &r.updated, w_upd),
                    pad_colored(&r.msgs, &r.msgs, w_msgs),
                    pad_colored(&r.last, &r.last, w_last),
                    pad_colored(&unread, &r.unread, w_unread),
                    if r.left {
                        color::inactive(&title)
                    } else {
                        title
                    },
                    if r.left {
                        color::inactive(" [left]")
                    } else {
                        String::new()
                    },
                );
            }
            println!("{}", color::label(&"-".repeat(sep_len)));
            println!("{}", color::label(&color::plural(count, "chat")));
        }
        ChatCommand::New { title, team } => {
            let me = acting_member(root)?;
            let title = title.join(" ");
            if title.trim().is_empty() {
                anyhow::bail!("a chat needs a name");
            }
            let (kind, participants) = new_chat_shape(team, &me);
            let mut chat = joy_chat_store::chats::open_chat(
                root,
                participants,
                Some(title.clone()),
                chrono::Utc::now(),
            )?;
            chat.kind = kind;
            chat.created_by = Some(me);
            joy_chat_store::chats::save_chat(root, &mut chat)?;
            println!(
                "Created {} {}",
                color::id(chat.joy_id.as_deref().unwrap_or(&chat.id)),
                title
            );
        }
        ChatCommand::Send { id, text } => {
            let identity = acting_identity(root)?;
            let me = identity.member.clone();
            let mut chat = find_chat(root, &id)?;
            let text = text.join(" ");
            if text.trim().is_empty() {
                anyhow::bail!("nothing to send");
            }
            // An AI turn is started by the client that SENDS the message,
            // under the sender's delegation (the app: web on the platform
            // host, desktop on the local host). This command has no chat
            // session and no turn host, so an AI it addresses would never
            // answer - and the sender would never learn why (JOY-0270-40,
            // Horst 2026-08-30: refuse, do not send into the void).
            let project = joy_core::store::load_project(root)?;
            let members: Vec<String> = project.member_keys().cloned().collect();
            let addressed = joy_chat::mentions::leading_mentions(&text, &members);
            if let Some(ai) = addressed.iter().find(|id| project.is_ai(id)) {
                anyhow::bail!(
                    "@{} answers only when addressed from the app (an AI turn runs under the sender's chat session there); nothing sent. Address {} in the app, or send the message without the mention.",
                    ai, ai
                );
            }
            // An @name at the START takes that member into the chat (Horst
            // 2026-09-14, JAPP-02C4-E6), the same rule the app's write
            // follows: they can read the chat and find the line in
            // `joy chat ls --mine`.
            joy_chat::turns::take_along(&mut chat, &text, &members);
            match identity.delegated_by {
                // an AI acting for a person says so on the message, the
                // way its turn replies do (the app shows "delegated by")
                Some(by) => {
                    joy_chat_store::chats::append_ai_reply(
                        root,
                        &mut chat,
                        me,
                        text,
                        chrono::Utc::now(),
                        None,
                        Some(by.id().to_string()),
                        None,
                        None,
                        None,
                    )?;
                }
                None => {
                    joy_chat_store::chats::append_message(
                        root,
                        &mut chat,
                        me,
                        text,
                        chrono::Utc::now(),
                    )?;
                }
            }
            // the confirmation is printed by run() AFTER the push to the
            // forge, with the honest time (JOY-026A-F2)
        }
        ChatCommand::Add { id, member } => {
            let me = acting_member(root)?;
            let mut chat = find_chat(root, &id)?;
            joy_chat_store::chats::add_participant(
                root,
                &mut chat,
                joy_core::member_ref::MemberRef::new(member),
                &me,
                chrono::Utc::now(),
            )?;
            println!("added");
        }
        ChatCommand::Leave { id } => {
            let me = acting_member(root)?;
            let mut chat = find_chat(root, &id)?;
            joy_chat_store::chats::leave(root, &mut chat, &me, chrono::Utc::now())?;
            println!("left {}", chat.title.as_deref().unwrap_or(&chat.id));
        }
        ChatCommand::Delete { id, for_all } => {
            let me = acting_member(root)?;
            let mut chat = find_chat(root, &id)?;
            if for_all {
                joy_chat_store::chats::delete_for_all(root, &mut chat, &me, chrono::Utc::now())?;
                println!("deleted for everyone (read-only until each member removes it)");
            } else {
                joy_chat_store::chats::delete_for_me(root, &mut chat, &me, chrono::Utc::now())?;
                println!("deleted for you");
            }
        }
        ChatCommand::Rename { id, title } => {
            let mut chat = find_chat(root, &id)?;
            joy_chat_store::chats::rename(root, &mut chat, title.join(" "))?;
            println!("renamed");
        }
        ChatCommand::Info { id } => {
            let me = acting_member(root)?;
            let chat = find_chat(root, &id)?;
            // team chats carry no explicit list: everyone in the project
            // is in (JOY-026E-0F: "0 participant(s)" for a team chat)
            let participants = joy_chat_store::chats::effective_participants(root, &chat)?;
            println!(
                "{} — {} participant(s), {} message(s)",
                chat.title.as_deref().unwrap_or("(untitled)"),
                participants.len(),
                chat.messages.len(),
            );
            println!("your unread: {}", chat.unread_count(me.id()));
            if let Some(last) = chat.messages.last() {
                let readers = chat.read_by(last);
                println!(
                    "latest read by {}/{}: {}",
                    readers.len(),
                    participants.len(),
                    if readers.is_empty() {
                        "(nobody yet)".to_string()
                    } else {
                        readers
                            .iter()
                            .map(|r| color::user(r))
                            .collect::<Vec<_>>()
                            .join(", ")
                    },
                );
            }
            for p in &participants {
                // padded on the shown name, coloured after: the escape
                // codes must not count into the column
                let name = joy_core::member_ref::resolve_str(p.id());
                let pad = 28usize.saturating_sub(name.chars().count());
                println!(
                    "  {}{} {} unread",
                    color::user(p.id()),
                    " ".repeat(pad),
                    chat.unread_count(p.id())
                );
            }
        }
        ChatCommand::Show {
            id,
            unread,
            last,
            since,
        } => {
            // The same resolver as every other chat command (JOY-0271-34):
            // number, MPS-CHAT-0010 or name.
            let me = acting_member(root)?;
            let mut chat = find_chat(root, &id)?;
            let participants = joy_chat_store::chats::effective_participants(root, &chat)?;
            let cutoff = match since.as_deref() {
                Some(age) => Some(chrono::Utc::now() - parse_age(age)?),
                None => None,
            };
            let unread_from = unread.then(|| chat.unread_count(me.id()));
            let total = chat.messages.len();
            let shown: Vec<&joy_chat::model::chat::ChatMessage> = chat
                .messages
                .iter()
                .enumerate()
                .filter(|(i, m)| {
                    cutoff.is_none_or(|c| m.at >= c) && unread_from.is_none_or(|n| *i + n >= total)
                })
                .map(|(_, m)| m)
                .collect();
            let shown: Vec<_> = match last {
                Some(n) if n < shown.len() => shown[shown.len() - n..].to_vec(),
                _ => shown,
            };
            println!(
                "{} — {} participant(s), {} of {} message(s)",
                chat.title.as_deref().unwrap_or("(untitled)"),
                participants.len(),
                shown.len(),
                total
            );
            for m in shown {
                // members show through the resolver, never by their ref:
                // the author, the delegator and every @ref in the text (a
                // notice's "@x left", a mention), old lines included
                let by = match &m.delegated_by {
                    Some(by) => format!(
                        "{} (delegated by {})",
                        color::user(m.author.id()),
                        color::user(by)
                    ),
                    None => color::user(m.author.id()),
                };
                println!(
                    "{}  {}  {}",
                    m.at.format("%Y-%m-%d %H:%M"),
                    by,
                    joy_core::member_ref::resolve_mentions(&m.text)
                );
                // Non-text parts are named, never dropped (JOY-024C-97):
                // the CLI cannot show an image, but it must say one is
                // there.
                for part in &m.parts {
                    use joy_chat::model::chat::MessagePart;
                    let label = match part {
                        MessagePart::Text { text } => joy_core::member_ref::resolve_mentions(text),
                        MessagePart::Image { label, .. }
                        | MessagePart::Audio { label, .. }
                        | MessagePart::Resource { label, .. } => label.clone(),
                        MessagePart::ResourceLink { uri, label } => {
                            if label.is_empty() {
                                uri.clone()
                            } else {
                                format!("{label} <{uri}>")
                            }
                        }
                    };
                    println!("                    [{}] {}", part.kind_word(), label);
                }
            }
            // showing is reading, as in the apps: the read marker moves
            // and rides to the forge with the next delivery
            joy_chat_store::chats::mark_read(root, &mut chat, &me, chrono::Utc::now())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod sync_tests {
    use super::*;
    use joy_core::error::JoyError;
    use joy_core::vcs::contact::{ContactError, Failure};

    fn refused(failure: Failure, message: &str) -> JoyError {
        JoyError::Contact(Box::new(ContactError {
            failure,
            message: message.to_string(),
            detail: Some("chats push; libgit2 said so".into()),
            action: None,
            next_try: None,
            self_imposed: false,
            renew_hint: false,
        }))
    }

    /// The vocabulary is the classifier's, and this file only decides
    /// what did not happen. The four substring rules that used to read
    /// git's stderr here are gone with the git process.
    #[test]
    fn the_words_of_the_classifier_are_the_words_of_this_file() {
        let error = refused(Failure::NoPushRights, "You can read this repository.");
        let refusal = crate::contact_report::Refusal::of("github.com", &error);
        assert_eq!(refusal.state, "no_push_rights");
        assert_eq!(refusal.message, "You can read this repository.");
        assert_eq!(
            refusal.detail.as_deref(),
            Some("chats push; libgit2 said so")
        );
    }

    /// The two halves of the line this file has always printed: a chat
    /// is committed before any contact, so a failed delivery says the
    /// chat is safe and a failed fetch says what is on the screen.
    #[test]
    fn each_direction_says_what_did_not_happen_and_what_comes_next() {
        assert_eq!(
            Way::Push.headline(),
            "chat stays committed locally, push failed"
        );
        assert_eq!(Way::Push.tail(), "the next send or read retries");
        assert_eq!(Way::Fetch.headline(), "chats not fetched");
        assert_eq!(
            Way::Fetch.tail(),
            "local state shown, the next send or read retries"
        );
    }

    /// A project with no remote is local only: nothing is contacted and
    /// nothing is said about a forge that is not there.
    #[test]
    fn a_checkout_without_the_remote_contacts_nobody() {
        let dir = tempfile::tempdir().unwrap();
        git2::Repository::init(dir.path()).unwrap();
        assert!(!has_chat_remote(dir.path()));
        // Neither entry point may panic or contact anything here.
        sync_ref(dir.path());
        deliver_ref(dir.path());
    }

    /// The probe and the contact ask ONE question. A checkout whose only
    /// remote is not called `origin` syncs chats, because that is the
    /// remote `origin_or_first` contacts; the old probe asked
    /// `sync.remote` (default `origin`) and skipped it.
    #[test]
    fn a_checkout_whose_only_remote_is_not_origin_still_syncs() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        repo.remote("upstream", "https://example.invalid/a.git")
            .unwrap();
        assert!(has_chat_remote(dir.path()));
        assert_eq!(
            joy_core::vcs::forge::default_remote_name(dir.path()).as_deref(),
            Some("upstream"),
            "the probe names the remote the engine contacts"
        );
    }
}

#[cfg(test)]
mod new_chat_tests {
    use super::*;

    #[test]
    fn chat_new_is_personal_and_team_is_for_the_whole_project() {
        let me = joy_core::member_ref::MemberRef::new("horst@example.com");
        let (kind, who) = new_chat_shape(false, &me);
        assert_eq!(kind, joy_chat::model::chat::ChatKind::Direct);
        assert_eq!(who, vec![me.clone()]);
        let (kind, who) = new_chat_shape(true, &me);
        assert_eq!(kind, joy_chat::model::chat::ChatKind::Team);
        assert!(who.is_empty());
    }
}
