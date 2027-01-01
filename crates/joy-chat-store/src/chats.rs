// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Read/write for chats, persisted sealed on the `refs/joy/chats` ref through
//! [`crate::chat_store`].

use std::path::Path;

use chrono::{DateTime, Utc};

use joy_chat::model::chat::{Chat, ChatKind, ChatMessage, MessageKind};
use joy_core::error::JoyError;
use joy_core::member_ref::MemberRef;
use joy_core::model::config::InteractionLevel;

/// Legacy subdir under `.joy/`; only the migration uses it, to find and remove
/// stale working-tree files.
pub const CHATS_DIR: &str = "chats";

pub fn new_chat_id() -> String {
    // A full 128-bit opaque id (32 hex chars). The tree name is the only
    // plaintext a chat leaks, so it carries no structure a keyless reader could
    // read.
    uuid::Uuid::new_v4().simple().to_string()
}

/// The id prefix chats count under: `<ACRONYM>-CHAT-`.
pub fn joy_id_prefix(root: &Path) -> Result<String, JoyError> {
    Ok(format!("{}-CHAT-", joy_core::store::load_acronym(root)?))
}

/// The next joy id for a chat: the counter above every counter in
/// `taken`, the suffix hashed from the chat's opaque id (a chat has no
/// title to hash, and two chats created at once must still differ).
fn next_joy_id(prefix: &str, taken: &[String], hex_id: &str) -> String {
    let max = taken
        .iter()
        .filter_map(|id| id.strip_prefix(prefix))
        .filter_map(|rest| rest.get(..4))
        .filter_map(|c| u16::from_str_radix(c, 16).ok())
        .max()
        .unwrap_or(0);
    let suffix = joy_core::items::title_hash_suffix(hex_id);
    format!("{prefix}{:04X}-{suffix}", max.saturating_add(1))
}

/// Give every chat without a joy id one, in creation order: returns whether
/// anything changed. An old General chat keeps its name as its address and
/// takes no number.
pub fn assign_joy_ids(root: &Path, chats: &mut [Chat]) -> Result<bool, JoyError> {
    let prefix = joy_id_prefix(root)?;
    let mut taken: Vec<String> = chats.iter().filter_map(|c| c.joy_id.clone()).collect();
    let mut order: Vec<usize> = (0..chats.len())
        .filter(|&i| chats[i].joy_id.is_none() && chats[i].id != OLD_GENERAL_CHAT_ID)
        .collect();
    order.sort_by_key(|&i| chats[i].created);
    let changed = !order.is_empty();
    for i in order {
        let id = next_joy_id(&prefix, &taken, &chats[i].id);
        taken.push(id.clone());
        chats[i].joy_id = Some(id);
    }
    Ok(changed)
}

/// Save a chat onto `refs/joy/chats` (never the working branch), sealed. Needs
/// a writer seed and an identity to wrap for; otherwise nothing is persisted
/// and the call is refused. Sealing mutates the caller's chat too (crypt
/// header, per-message envelopes), so a publisher holds the sealed form the
/// wire needs.
pub fn save_chat(root: &Path, chat: &mut Chat) -> Result<(), JoyError> {
    // Persists through [`crate::chat_store`] (opaque keys/log tree; migrates a
    // legacy chat in place). The in-memory `chat` stays OPENED for the caller.
    if let Some(seed) = crate::writer::seed() {
        if crate::chat_store::can_seal(root, chat) {
            return crate::chat_store::save(root, chat, &seed);
        }
    }
    // No key, nothing sealed, nothing persisted, ever. A project whose members
    // have identities waits for the passphrase; a project without any identity
    // is told to create one first.
    let has_identity = joy_core::store::load_project(root)
        .map(|p| p.members().any(|(_, m)| m.verify_key.is_some()))
        .unwrap_or(false);
    Err(JoyError::AuthFailed(if has_identity {
        "chat not persisted: authenticate first".into()
    } else {
        "chat not persisted: chats are always sealed and this project has no identity yet. \
         Run `joy auth init` first."
            .into()
    }))
}

/// Load one chat by id, opened, from the sealed store. An unmigrated
/// pre-sealing chat is invisible here until the chat migration converts it (it
/// runs at every version sync and platform project load).
pub fn load_chat(root: &Path, id: &str) -> Result<Option<Chat>, JoyError> {
    let Some(seed) = crate::writer::seed() else {
        return Ok(None);
    };
    match crate::chat_store::load(root, id, &seed)? {
        Some(mut chat) => {
            normalize(&mut chat);
            Ok(Some(chat))
        }
        None => Ok(None),
    }
}

/// Load every chat, opened, newest-updated first, from the sealed store (see
/// [`load_chat`] on unmigrated pre-sealing chats).
pub fn load_chats(root: &Path) -> Result<Vec<Chat>, JoyError> {
    let mut out: Vec<Chat> = Vec::new();
    if let Some(seed) = crate::writer::seed() {
        for mut chat in crate::chat_store::load_all(root, &seed)? {
            normalize(&mut chat);
            out.push(chat);
        }
        if assign_joy_ids(root, &mut out)? {
            for chat in out.iter_mut().filter(|c| c.id != OLD_GENERAL_CHAT_ID) {
                save_chat(root, chat)?;
            }
        }
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.updated));
    Ok(out)
}

/// Open (or create) a chat and persist it.
pub fn open_chat(
    root: &Path,
    participants: Vec<MemberRef>,
    title: Option<String>,
    now: DateTime<Utc>,
) -> Result<Chat, JoyError> {
    let mut chat = Chat::new(new_chat_id(), participants, now);
    chat.title = title;
    // its joy id: the counter above every chat this side can see
    let taken: Vec<String> = load_chats(root)?
        .into_iter()
        .filter_map(|c| c.joy_id)
        .collect();
    if let Ok(prefix) = joy_id_prefix(root) {
        chat.joy_id = Some(next_joy_id(&prefix, &taken, &chat.id));
    }
    save_chat(root, &mut chat)?;
    Ok(chat)
}

/// Append a member message and persist. Refuses on a frozen
/// (delete-for-all) chat. Returns the appended message.
pub fn append_message(
    root: &Path,
    chat: &mut Chat,
    author: MemberRef,
    text: impl Into<String>,
    now: DateTime<Utc>,
) -> Result<ChatMessage, JoyError> {
    if chat.read_only {
        return Err(JoyError::GuardDenied(format!(
            "chat {} was deleted for everyone and is read-only",
            chat.id
        )));
    }
    append_kind(root, chat, author, text, MessageKind::Text, now)
}

/// Append a system notice ("@xy left"); allowed even on read-only chats
/// (the delete-for-all notice itself must land).
pub fn append_notice(
    root: &Path,
    chat: &mut Chat,
    author: MemberRef,
    text: impl Into<String>,
    now: DateTime<Utc>,
) -> Result<ChatMessage, JoyError> {
    append_kind(root, chat, author, text, MessageKind::Notice, now)
}

fn append_kind(
    root: &Path,
    chat: &mut Chat,
    author: MemberRef,
    text: impl Into<String>,
    kind: MessageKind,
    now: DateTime<Utc>,
) -> Result<ChatMessage, JoyError> {
    append_kind_with_id(root, chat, author, text, kind, now, None)
}

/// The channel append: a caller that minted the message id client-side passes
/// it through, making retries idempotent. An id already in the chat is a
/// successful no-op returning the stored copy.
pub fn append_kind_with_id(
    root: &Path,
    chat: &mut Chat,
    author: MemberRef,
    text: impl Into<String>,
    kind: MessageKind,
    now: DateTime<Utc>,
    id: Option<String>,
) -> Result<ChatMessage, JoyError> {
    let id = id.unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
    if let Some(existing) = chat.messages.iter().find(|m| m.id == id) {
        return Ok(existing.clone());
    }
    let message = ChatMessage {
        id,
        at: now,
        author,
        text: text.into(),
        kind,
        delegated_by: None,
        turn_ms: None,
        tool_steps: None,
        tool: None,
        payload: None,
        details: None,
        attempt: 0,
        reason: None,
        parts: Vec::new(),
    };
    chat.messages.push(message.clone());
    chat.updated = now;
    save_chat(root, chat)?;
    Ok(message)
}

/// Persist an AI turn's reply WITH its attribution and cost metadata
/// (delegated-by, wall time, tool steps): the info icon must survive a reload
/// like everything else in the chat.
#[allow(clippy::too_many_arguments)]
pub fn append_ai_reply(
    root: &Path,
    chat: &mut Chat,
    author: MemberRef,
    text: impl Into<String>,
    now: DateTime<Utc>,
    id: Option<String>,
    delegated_by: Option<String>,
    turn_ms: Option<u32>,
    tool_steps: Option<u32>,
    details: Option<String>,
) -> Result<ChatMessage, JoyError> {
    let message = append_kind_with_id(root, chat, author, text, MessageKind::Text, now, id)?;
    let stored = chat
        .messages
        .iter_mut()
        .find(|m| m.id == message.id)
        .expect("just appended");
    stored.delegated_by = delegated_by;
    stored.turn_ms = turn_ms;
    stored.tool_steps = tool_steps;
    stored.details = details;
    let enriched = stored.clone();
    save_chat(root, chat)?;
    Ok(enriched)
}

/// Persist a tool's answer: the frozen result snapshot of a command. The author
/// stays the initiating member; rendering keys on the kind. `text` is the
/// plain-text fallback for renderers that do not understand the payload.
#[allow(clippy::too_many_arguments)]
pub fn append_tool_result(
    root: &Path,
    chat: &mut Chat,
    author: MemberRef,
    tool: impl Into<String>,
    payload: impl Into<String>,
    text: impl Into<String>,
    now: DateTime<Utc>,
    id: Option<String>,
) -> Result<ChatMessage, JoyError> {
    if chat.read_only {
        return Err(JoyError::GuardDenied(format!(
            "chat {} was deleted for everyone and is read-only",
            chat.id
        )));
    }
    let message = append_kind_with_id(root, chat, author, text, MessageKind::Tool, now, id)?;
    let stored = chat
        .messages
        .iter_mut()
        .find(|m| m.id == message.id)
        .expect("just appended");
    stored.tool = Some(tool.into());
    stored.payload = Some(payload.into());
    let enriched = stored.clone();
    save_chat(root, chat)?;
    Ok(enriched)
}

/// Every load path funnels through here: pre-channel messages get their
/// deterministic synthetic id and the timeline is ordered by time, identically
/// on every client because seq = position.
fn normalize(chat: &mut Chat) {
    for m in &mut chat.messages {
        if m.id.is_empty() {
            m.id = m.synthetic_id();
        }
    }
    chat.messages
        .sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
}

/// The fixed id old General chats carry. An old General chat is a team chat in
/// every rule; the id only keeps it out of the joy-id numbering.
const OLD_GENERAL_CHAT_ID: &str = "general";

/// PAIRED with the TS mirror `effectiveParticipants`
/// (app/packages/tools/chat-client/src/types.ts): change BOTH or neither.
///
/// Effective participants: team chats (and old General chats) carry an empty
/// list meaning every project member; direct chats list their members.
pub fn effective_participants(
    root: &Path,
    chat: &Chat,
) -> Result<Vec<joy_core::member_ref::MemberRef>, JoyError> {
    if matches!(chat.kind, ChatKind::General | ChatKind::Team) && chat.participants.is_empty() {
        let project = joy_core::store::load_project(root)?;
        return Ok(project
            .members()
            .filter(|(_, member)| member.kind != joy_core::model::project::MemberKind::Plugin)
            .map(|(key, _)| joy_core::member_ref::MemberRef::new(key.clone()))
            .collect());
    }
    Ok(chat.participants.clone())
}

/// Whether a member sees this chat: team chats (and old General chats) are
/// visible to every project member, direct chats to their participants.
/// Deleting for yourself hides any chat until an @mention pulls you back (see
/// [`readd_mentioned_humans`]).
pub fn visible_to(chat: &Chat, member: &joy_core::member_ref::MemberRef) -> bool {
    if chat.deleted_for.iter().any(|m| m.id() == member.id()) {
        return false;
    }
    match chat.kind {
        ChatKind::General | ChatKind::Team => true,
        ChatKind::Direct => chat.participants.iter().any(|p| p.id() == member.id()),
    }
}

/// An @mention pulls a human back: it clears their delete-for-me mark
/// (team chats) and re-adds them to a direct chat's participants. AI
/// mentions are handled by `chat_turns::add_mentioned_ais` (joy-ai).
pub fn readd_mentioned_humans(
    root: &Path,
    chat: &mut Chat,
    text: &str,
    by: &joy_core::member_ref::MemberRef,
    now: DateTime<Utc>,
) -> Result<bool, JoyError> {
    if chat.read_only {
        return Ok(false);
    }
    let project = joy_core::store::load_project(root)?;
    let humans: Vec<String> = project
        .members()
        .filter(|(_, member)| member.kind == joy_core::model::project::MemberKind::Person)
        .map(|(key, _)| key.clone())
        .collect();
    let mentioned: Vec<String> = joy_chat::mentions::mentions(text, &humans)
        .into_iter()
        .cloned()
        .collect();
    let mut changed = false;
    for member in mentioned {
        let before = chat.deleted_for.len();
        chat.deleted_for.retain(|m| m.id() != member);
        if chat.deleted_for.len() != before {
            changed = true;
        }
        if chat.kind == ChatKind::Direct && !chat.participants.iter().any(|p| p.id() == member) {
            add_participant(
                root,
                chat,
                joy_core::member_ref::MemberRef::new(member),
                by,
                now,
            )?;
            changed = true;
        }
    }
    if changed {
        chat.updated = now;
        save_chat(root, chat)?;
    }
    Ok(changed)
}

/// Leave a chat: drop the member from participants and post the notice.
pub fn leave(
    root: &Path,
    chat: &mut Chat,
    member: &MemberRef,
    now: DateTime<Utc>,
) -> Result<(), JoyError> {
    chat.participants.retain(|p| p.id() != member.id());
    append_notice(
        root,
        chat,
        member.clone(),
        format!("@{} left", member.id()),
        now,
    )?;
    Ok(())
}

/// Add (or re-add) a member and post the notice.
pub fn add_participant(
    root: &Path,
    chat: &mut Chat,
    member: MemberRef,
    added_by: &MemberRef,
    now: DateTime<Utc>,
) -> Result<(), JoyError> {
    if chat.read_only {
        return Err(JoyError::GuardDenied(format!(
            "chat {} was deleted for everyone and is read-only",
            chat.id
        )));
    }
    if !chat.participants.iter().any(|p| p.id() == member.id()) {
        chat.participants.push(member.clone());
        append_notice(
            root,
            chat,
            added_by.clone(),
            format!("@{} was added", member.id()),
            now,
        )?;
    }
    Ok(())
}

/// Advance `member`'s sealed read watermark to `now`, held in the chat. No-op
/// when it would not move forward. Reading is not activity: `updated` is
/// untouched.
pub fn mark_read(
    root: &Path,
    chat: &mut Chat,
    member: &MemberRef,
    now: DateTime<Utc>,
) -> Result<(), JoyError> {
    let advances = chat
        .read_markers
        .get(member.id())
        .is_none_or(|w| now.timestamp_millis() > w.timestamp_millis());
    if !advances {
        return Ok(());
    }
    chat.read_markers.insert(member.id().to_string(), now);
    save_chat(root, chat)
}

pub fn rename(root: &Path, chat: &mut Chat, title: impl Into<String>) -> Result<(), JoyError> {
    chat.title = Some(title.into());
    // `updated` is MESSAGE activity (the recency sort key): renaming must not
    // push a chat up the list.
    save_chat(root, chat)
}

/// Set the subtitle. Like [`rename`], not an activity bump.
pub fn set_subtitle(
    root: &Path,
    chat: &mut Chat,
    subtitle: impl Into<String>,
) -> Result<(), JoyError> {
    chat.subtitle = Some(subtitle.into());
    save_chat(root, chat)
}

/// Delete for everyone: freeze the chat and post the notice. The file
/// stays until every participant also deleted it locally.
pub fn delete_for_all(
    root: &Path,
    chat: &mut Chat,
    by: &MemberRef,
    now: DateTime<Utc>,
) -> Result<(), JoyError> {
    append_notice(
        root,
        chat,
        by.clone(),
        format!("@{} deleted this chat", by.id()),
        now,
    )?;
    chat.read_only = true;
    // The deleter never sees the chat again: deleting for everyone deletes for
    // me too; the OTHERS keep it read-only until each removed it for
    // themselves.
    if !chat.deleted_for.iter().any(|m| m.id() == by.id()) {
        chat.deleted_for.push(by.clone());
    }
    chat.updated = now;
    save_chat(root, chat)?;
    collect_if_everyone_deleted(root, chat);
    Ok(())
}

/// A member's local delete of a frozen chat. Once every participant did,
/// the file itself is removed (garbage collection).
pub fn delete_for_me(
    root: &Path,
    chat: &mut Chat,
    member: &MemberRef,
    now: DateTime<Utc>,
) -> Result<(), JoyError> {
    if !chat.deleted_for.iter().any(|m| m.id() == member.id()) {
        // The others are notified as for delete-for-all; a frozen chat takes no
        // writes.
        if !chat.read_only {
            append_notice(
                root,
                chat,
                member.clone(),
                format!("@{} left this chat", member.id()),
                now,
            )?;
        }
        chat.deleted_for.push(member.clone());
        chat.updated = now;
        save_chat(root, chat)?;
    }
    collect_if_everyone_deleted(root, chat);
    Ok(())
}

/// Garbage collection: once every human of the chat's effective membership
/// deleted it for themselves, the file leaves the repo. A team chat's empty
/// participant list means the whole project. An unreadable project skips the
/// check.
fn collect_if_everyone_deleted(root: &Path, chat: &Chat) {
    let Ok(members) = effective_participants(root, chat) else {
        return;
    };
    let humans: Vec<_> = members
        .iter()
        .filter(|p| !joy_core::model::project::is_ai_member(p.id()))
        .collect();
    let everyone_done = !humans.is_empty()
        && humans
            .iter()
            .all(|p| chat.deleted_for.iter().any(|m| m.id() == p.id()));
    if everyone_done {
        let _ = crate::chat_ref::remove_chat(root, &chat.id);
    }
}

/// Set (`Some`) or clear (`None`) the interaction level of `delegator`'s turns
/// of `agent` in this chat. A private preference of the delegator: no notice,
/// `updated` does not move. Refused on a frozen chat, like [`append_message`].
/// Setting the stored value is a no-op without a write.
pub fn set_interaction_level(
    root: &Path,
    chat: &mut Chat,
    member: &MemberRef,
    delegator: &MemberRef,
    level: Option<InteractionLevel>,
) -> Result<(), JoyError> {
    if chat.read_only {
        return Err(JoyError::GuardDenied(format!(
            "chat {} was deleted for everyone and is read-only",
            chat.id
        )));
    }
    if chat.interaction_level_override(member.id(), delegator.id()) == level {
        return Ok(());
    }
    match level {
        Some(level) => {
            chat.interaction_levels
                .entry(member.id().to_string())
                .or_default()
                .insert(delegator.id().to_string(), level);
        }
        None => {
            if let Some(per_delegator) = chat.interaction_levels.get_mut(member.id()) {
                per_delegator.remove(delegator.id());
                if per_delegator.is_empty() {
                    chat.interaction_levels.remove(member.id());
                }
            }
        }
    }
    save_chat(root, chat)
}

/// Record the ACP session id of an AI participant and persist.
pub fn set_ai_session(
    root: &Path,
    chat: &mut Chat,
    member: &MemberRef,
    session_id: impl Into<String>,
    now: DateTime<Utc>,
) -> Result<(), JoyError> {
    chat.ai_sessions
        .insert(member.id().to_string(), session_id.into());
    chat.updated = now;
    save_chat(root, chat)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(sec: u32) -> DateTime<Utc> {
        format!("2026-07-04T00:00:{sec:02}Z").parse().unwrap()
    }

    /// A tempdir that is a real joy PROJECT with identities, plus the writer
    /// seed installed for this thread. Chats are always sealed, so even the
    /// rule tests write through the sealed store and need members with keys.
    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        joy_core::init::init(joy_core::init::InitOptions {
            name: Some("Chats".into()),
            acronym: Some("CH".into()),
            user: Some("horst@example.com".into()),
            ..joy_core::init::InitOptions::new(dir.path().to_path_buf())
        })
        .unwrap();
        let seed = [5u8; 32];
        let mut project = joy_core::store::load_project(dir.path()).unwrap();
        project
            .member_by_key_mut("horst@example.com")
            .unwrap()
            .verify_key = Some(
            joy_core::auth::IdentityKeypair::from_seed(&seed)
                .public_key()
                .to_hex(),
        );
        for (member, other_seed) in [
            ("geordi@example.org", [6u8; 32]),
            ("claude", [7u8; 32]),
            ("a@x", [8u8; 32]),
            ("x@y.z", [9u8; 32]),
        ] {
            let capabilities = if joy_core::model::project::is_ai_member(member) {
                joy_core::model::project::MemberCapabilities::all_for_ai()
            } else {
                joy_core::model::project::MemberCapabilities::All
            };
            let mut m = joy_core::model::project::Member::of_kind(
                if joy_core::model::project::is_ai_member(member) {
                    joy_core::model::project::MemberKind::Ai
                } else {
                    joy_core::model::project::MemberKind::Person
                },
                capabilities,
            );
            m.verify_key = Some(
                joy_core::auth::IdentityKeypair::from_seed(&other_seed)
                    .public_key()
                    .to_hex(),
            );
            project.register_member(member, m).unwrap();
        }
        joy_core::store::write_yaml(
            &joy_core::store::joy_dir(dir.path()).join(joy_core::store::PROJECT_FILE),
            &project,
        )
        .unwrap();
        crate::writer::set_thread_seed(Some(Some(seed)));
        dir
    }

    #[test]
    fn chat_roundtrip_append_and_ai_session() {
        let dir = repo();
        let horst = MemberRef::new("horst@example.com");
        let geordi = MemberRef::new("geordi@example.org");
        let claude = MemberRef::new("claude");

        let mut chat = open_chat(
            dir.path(),
            vec![horst.clone(), geordi.clone(), claude.clone()],
            Some("Standup".into()),
            ts(0),
        )
        .unwrap();

        append_message(dir.path(), &mut chat, horst.clone(), "moin", ts(1)).unwrap();
        append_message(dir.path(), &mut chat, geordi.clone(), "hi Horst", ts(2)).unwrap();
        set_ai_session(dir.path(), &mut chat, &claude, "acp-session-42", ts(3)).unwrap();

        let loaded = load_chat(dir.path(), &chat.id).unwrap().unwrap();
        // The sealed store reconstructs participants as a SET and derives
        // `updated` from content events (a session stamp is bookkeeping and
        // moves nothing), so the comparison normalizes exactly those two.
        let normalize = |mut c: Chat| {
            c.participants.sort_by(|a, b| a.id().cmp(b.id()));
            c.updated = ts(0);
            // The load numbers a chat that has no joy id yet.
            c.joy_id = None;
            c
        };
        assert_eq!(normalize(loaded.clone()), normalize(chat.clone()));
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.messages[0].text, "moin");
        assert_eq!(loaded.messages[1].author, geordi);
        assert_eq!(loaded.ai_sessions.get("claude").unwrap(), "acp-session-42");

        let all = load_chats(dir.path()).unwrap();
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn an_old_general_chat_is_a_team_chat_in_every_rule() {
        // A new project has no chat at all.
        let dir = repo();
        assert!(load_chats(dir.path()).unwrap().is_empty());
        // An old General chat still reads and is renamed, left and deleted like
        // any team chat.
        let mut old = Chat::new(OLD_GENERAL_CHAT_ID, Vec::new(), ts(0));
        old.kind = ChatKind::General;
        old.title = Some("General".into());
        save_chat(dir.path(), &mut old).unwrap();
        let mut g = load_chat(dir.path(), OLD_GENERAL_CHAT_ID).unwrap().unwrap();
        let horst = MemberRef::new("horst@example.com");
        assert!(visible_to(&g, &horst));
        rename(dir.path(), &mut g, "Lounge").unwrap();
        leave(dir.path(), &mut g, &horst, ts(1)).unwrap();
        delete_for_me(dir.path(), &mut g, &horst, ts(2)).unwrap();
        assert!(!visible_to(&g, &horst));
        delete_for_all(dir.path(), &mut g, &horst, ts(3)).unwrap();
        assert!(g.read_only);
        // It takes no number.
        let all = load_chats(dir.path()).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].title.as_deref(), Some("Lounge"));
        assert!(all[0].joy_id.is_none());
    }

    #[test]
    fn team_chats_are_visible_to_everyone_until_self_deleted() {
        let dir = repo();
        let horst = MemberRef::new("horst@example.com");
        let geordi = MemberRef::new("geordi@example.org");
        // a team chat: empty participants = the whole team, dynamically
        let mut team = open_chat(dir.path(), Vec::new(), Some("Warp".into()), ts(0)).unwrap();
        assert!(visible_to(&team, &horst));
        assert!(visible_to(&team, &geordi));
        delete_for_me(dir.path(), &mut team, &geordi, ts(1)).unwrap();
        assert!(visible_to(&team, &horst));
        assert!(!visible_to(&team, &geordi));
        let direct = {
            let mut c = open_chat(dir.path(), vec![horst.clone()], None, ts(2)).unwrap();
            c.kind = ChatKind::Direct;
            save_chat(dir.path(), &mut c).unwrap();
            c
        };
        assert!(visible_to(&direct, &horst));
        assert!(!visible_to(&direct, &geordi));
    }

    #[test]
    fn delete_semantics_deleter_vanishes_others_keep_read_only() {
        let dir = repo();
        std::fs::create_dir_all(dir.path().join(".joy")).unwrap();
        let mut project = joy_core::model::Project::new("T".to_string(), Some("T".to_string()));
        // Exactly these members, WITH identities: chats are always sealed, and
        // the GC rule under test counts the effective humans.
        for (member, seed_byte) in [
            ("horst@example.com", 5u8),
            ("geordi@example.org", 6u8),
            ("claude", 7u8),
        ] {
            let mut m = joy_core::model::project::Member::of_kind(
                if joy_core::model::project::is_ai_member(member) {
                    joy_core::model::project::MemberKind::Ai
                } else {
                    joy_core::model::project::MemberKind::Person
                },
                if joy_core::model::project::is_ai_member(member) {
                    joy_core::model::project::MemberCapabilities::all_for_ai()
                } else {
                    joy_core::model::project::MemberCapabilities::All
                },
            );
            m.verify_key = Some(
                joy_core::auth::IdentityKeypair::from_seed(&[seed_byte; 32])
                    .public_key()
                    .to_hex(),
            );
            project.register_member(member, m).unwrap();
        }
        joy_core::store::write_yaml(
            &joy_core::store::joy_dir(dir.path()).join(joy_core::store::PROJECT_FILE),
            &project,
        )
        .unwrap();
        let horst = MemberRef::new("horst@example.com");
        let geordi = MemberRef::new("geordi@example.org");

        let mut team = open_chat(dir.path(), Vec::new(), Some("Warp".into()), ts(0)).unwrap();

        delete_for_me(dir.path(), &mut team, &geordi, ts(1)).unwrap();
        assert!(team
            .messages
            .iter()
            .any(|m| m.text.contains("left this chat")));
        assert!(!visible_to(&team, &geordi));
        assert!(visible_to(&team, &horst));
        // The file survives: the other member has not deleted yet.
        assert!(load_chat(dir.path(), &team.id).unwrap().is_some());

        delete_for_all(dir.path(), &mut team, &horst, ts(2)).unwrap();
        assert!(team.read_only);
        assert!(!visible_to(&team, &horst));
        assert!(team
            .messages
            .iter()
            .any(|m| m.text.contains("deleted this chat")));

        // One member deleted for himself, the for-all marks the other:
        // every human done -> the file is gone
        delete_for_me(dir.path(), &mut team, &horst, ts(3)).unwrap();
        assert!(load_chat(dir.path(), &team.id).unwrap().is_none());
    }

    #[test]
    fn mention_pulls_a_self_deleted_human_back() {
        let dir = repo();
        std::fs::create_dir_all(dir.path().join(".joy")).unwrap();
        let mut project = joy_core::model::Project::new("T".to_string(), Some("T".to_string()));
        for (member, seed_byte) in [("horst@example.com", 5u8), ("geordi@example.org", 6u8)] {
            let mut m = joy_core::model::project::Member::of_kind(
                if joy_core::model::project::is_ai_member(member) {
                    joy_core::model::project::MemberKind::Ai
                } else {
                    joy_core::model::project::MemberKind::Person
                },
                if joy_core::model::project::is_ai_member(member) {
                    joy_core::model::project::MemberCapabilities::all_for_ai()
                } else {
                    joy_core::model::project::MemberCapabilities::All
                },
            );
            m.verify_key = Some(
                joy_core::auth::IdentityKeypair::from_seed(&[seed_byte; 32])
                    .public_key()
                    .to_hex(),
            );
            project.register_member(member, m).unwrap();
        }
        joy_core::store::write_yaml(
            &joy_core::store::joy_dir(dir.path()).join(joy_core::store::PROJECT_FILE),
            &project,
        )
        .unwrap();
        let horst = MemberRef::new("horst@example.com");
        let geordi = MemberRef::new("geordi@example.org");
        let mut team = open_chat(dir.path(), Vec::new(), Some("Warp".into()), ts(0)).unwrap();
        delete_for_me(dir.path(), &mut team, &geordi, ts(1)).unwrap();
        assert!(!visible_to(&team, &geordi));
        let changed = readd_mentioned_humans(
            dir.path(),
            &mut team,
            "@geordi@example.org schau mal",
            &horst,
            ts(2),
        )
        .unwrap();
        assert!(changed);
        assert!(visible_to(&team, &geordi));
    }

    #[test]
    fn leave_readd_and_delete_semantics() {
        let dir = repo();
        let horst = MemberRef::new("horst@example.com");
        let geordi = MemberRef::new("geordi@example.org");
        let mut chat = open_chat(
            dir.path(),
            vec![horst.clone(), geordi.clone()],
            Some("Release".into()),
            ts(0),
        )
        .unwrap();
        chat.created_by = Some(horst.clone());
        save_chat(dir.path(), &mut chat).unwrap();

        leave(dir.path(), &mut chat, &geordi, ts(1)).unwrap();
        assert_eq!(chat.participants.len(), 1);
        assert!(matches!(
            chat.messages.last().unwrap().kind,
            MessageKind::Notice
        ));
        assert!(chat.messages.last().unwrap().text.contains("left"));

        add_participant(dir.path(), &mut chat, geordi.clone(), &horst, ts(2)).unwrap();
        assert_eq!(chat.participants.len(), 2);
        assert!(chat.messages.last().unwrap().text.contains("was added"));

        delete_for_all(dir.path(), &mut chat, &horst, ts(3)).unwrap();
        assert!(chat.read_only);
        assert!(append_message(dir.path(), &mut chat, horst.clone(), "hi", ts(4)).is_err());
        assert!(add_participant(
            dir.path(),
            &mut chat,
            MemberRef::new("x@y.z"),
            &horst,
            ts(4)
        )
        .is_err());

        delete_for_me(dir.path(), &mut chat, &horst, ts(5)).unwrap();
        assert!(load_chat(dir.path(), &chat.id).unwrap().is_some());
        delete_for_me(dir.path(), &mut chat, &geordi, ts(6)).unwrap();
        assert!(load_chat(dir.path(), &chat.id).unwrap().is_none());
    }

    #[test]
    fn set_interaction_level_is_silent_persistent_and_idempotent() {
        let dir = repo();
        let horst = MemberRef::new("horst@example.com");
        let claude = MemberRef::new("claude");
        let mut chat =
            open_chat(dir.path(), vec![horst.clone(), claude.clone()], None, ts(0)).unwrap();

        set_interaction_level(
            dir.path(),
            &mut chat,
            &claude,
            &horst,
            Some(InteractionLevel::Confirmed),
        )
        .unwrap();
        assert_eq!(
            chat.interaction_level_override("claude", "horst@example.com"),
            Some(InteractionLevel::Confirmed)
        );
        // A private preference: NO notice, no message, no updated bump.
        assert!(chat.messages.is_empty());
        assert_eq!(chat.updated, ts(0));

        set_interaction_level(
            dir.path(),
            &mut chat,
            &claude,
            &horst,
            Some(InteractionLevel::Confirmed),
        )
        .unwrap();
        assert!(chat.messages.is_empty());

        // The override round-trips through the ref (participants come back as a
        // set, see the roundtrip test).
        let loaded = load_chat(dir.path(), &chat.id).unwrap().unwrap();
        let normalize = |mut c: Chat| {
            c.participants.sort_by(|a, b| a.id().cmp(b.id()));
            // The load numbers a chat that has no joy id yet.
            c.joy_id = None;
            c
        };
        assert_eq!(normalize(loaded.clone()), normalize(chat.clone()));

        set_interaction_level(dir.path(), &mut chat, &claude, &horst, None).unwrap();
        assert!(chat.interaction_levels.is_empty());
        assert!(chat.messages.is_empty());

        set_interaction_level(dir.path(), &mut chat, &claude, &horst, None).unwrap();
        assert!(chat.messages.is_empty());
    }

    #[test]
    fn set_interaction_level_keeps_other_delegators_and_refuses_frozen_chats() {
        let dir = repo();
        let horst = MemberRef::new("horst@example.com");
        let geordi = MemberRef::new("geordi@example.org");
        let claude = MemberRef::new("claude");
        let mut chat = open_chat(
            dir.path(),
            vec![horst.clone(), geordi.clone(), claude.clone()],
            None,
            ts(0),
        )
        .unwrap();

        set_interaction_level(
            dir.path(),
            &mut chat,
            &claude,
            &horst,
            Some(InteractionLevel::Autonomous),
        )
        .unwrap();
        set_interaction_level(
            dir.path(),
            &mut chat,
            &claude,
            &geordi,
            Some(InteractionLevel::Proposing),
        )
        .unwrap();
        set_interaction_level(dir.path(), &mut chat, &claude, &horst, None).unwrap();
        assert_eq!(
            chat.interaction_level_override("claude", "horst@example.com"),
            None
        );
        assert_eq!(
            chat.interaction_level_override("claude", "geordi@example.org"),
            Some(InteractionLevel::Proposing)
        );

        delete_for_all(dir.path(), &mut chat, &horst, ts(4)).unwrap();
        let denied = set_interaction_level(
            dir.path(),
            &mut chat,
            &claude,
            &geordi,
            Some(InteractionLevel::Autonomous),
        );
        assert!(denied.is_err());
    }

    #[test]
    fn rename_and_subtitle() {
        let dir = repo();
        let horst = MemberRef::new("horst@example.com");
        let mut chat = open_chat(dir.path(), vec![horst], None, ts(0)).unwrap();
        rename(dir.path(), &mut chat, "Sprint 13").unwrap();
        set_subtitle(dir.path(), &mut chat, "countdown").unwrap();
        let loaded = load_chat(dir.path(), &chat.id).unwrap().unwrap();
        assert_eq!(loaded.title.as_deref(), Some("Sprint 13"));
        assert_eq!(loaded.subtitle.as_deref(), Some("countdown"));
        assert_eq!(loaded.updated, ts(0));
    }
}

#[cfg(test)]
mod channel_tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 7, 5, 3, 0, 0).unwrap()
    }

    /// A tempdir that is a real joy PROJECT with identities, plus the writer
    /// seed installed for this thread. Chats are always sealed, so even the
    /// rule tests write through the sealed store and need members with keys.
    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        joy_core::init::init(joy_core::init::InitOptions {
            name: Some("Chats".into()),
            acronym: Some("CH".into()),
            user: Some("horst@example.com".into()),
            ..joy_core::init::InitOptions::new(dir.path().to_path_buf())
        })
        .unwrap();
        let seed = [5u8; 32];
        let mut project = joy_core::store::load_project(dir.path()).unwrap();
        project
            .member_by_key_mut("horst@example.com")
            .unwrap()
            .verify_key = Some(
            joy_core::auth::IdentityKeypair::from_seed(&seed)
                .public_key()
                .to_hex(),
        );
        for (member, other_seed) in [
            ("geordi@example.org", [6u8; 32]),
            ("claude", [7u8; 32]),
            ("a@x", [8u8; 32]),
            ("x@y.z", [9u8; 32]),
        ] {
            let mut m = joy_core::model::project::Member::of_kind(
                if joy_core::model::project::is_ai_member(member) {
                    joy_core::model::project::MemberKind::Ai
                } else {
                    joy_core::model::project::MemberKind::Person
                },
                if joy_core::model::project::is_ai_member(member) {
                    joy_core::model::project::MemberCapabilities::all_for_ai()
                } else {
                    joy_core::model::project::MemberCapabilities::All
                },
            );
            m.verify_key = Some(
                joy_core::auth::IdentityKeypair::from_seed(&other_seed)
                    .public_key()
                    .to_hex(),
            );
            project.register_member(member, m).unwrap();
        }
        joy_core::store::write_yaml(
            &joy_core::store::joy_dir(dir.path()).join(joy_core::store::PROJECT_FILE),
            &project,
        )
        .unwrap();
        // these tests write as a@x, so a@x's key is the one installed
        crate::writer::set_thread_seed(Some(Some([8u8; 32])));
        dir
    }

    #[test]
    fn append_mints_a_uuid_and_is_idempotent_per_id() {
        let dir = repo();
        let mut chat = open_chat(dir.path(), vec![MemberRef::new("a@x")], None, now()).unwrap();
        let m1 = append_message(dir.path(), &mut chat, MemberRef::new("a@x"), "hi", now()).unwrap();
        assert!(!m1.id.is_empty());
        // a retry with the SAME id (outbox resend) must not duplicate
        let again = append_kind_with_id(
            dir.path(),
            &mut chat,
            MemberRef::new("a@x"),
            "hi",
            MessageKind::Text,
            now(),
            Some(m1.id.clone()),
        )
        .unwrap();
        assert_eq!(again.id, m1.id);
        assert_eq!(chat.messages.len(), 1);
    }

    #[test]
    fn legacy_messages_get_stable_synthetic_ids_and_time_order() {
        // A message stored without an id (pre-channel) gets a
        // deterministic synthetic id on load and the timeline stays
        // time-ordered on every client.
        let dir = repo();
        let mut chat = open_chat(dir.path(), vec![MemberRef::new("a@x")], None, now()).unwrap();
        let mk = |sec: u32, text: &str| ChatMessage {
            id: String::new(),
            at: format!("2026-07-05T02:00:{sec:02}Z").parse().unwrap(),
            author: MemberRef::new("a@x"),
            text: text.into(),
            kind: MessageKind::Text,
            delegated_by: None,
            turn_ms: None,
            tool_steps: None,
            tool: None,
            payload: None,
            details: None,
            attempt: 0,
            reason: None,
            parts: Vec::new(),
        };
        chat.messages.push(mk(2, "second"));
        chat.messages.push(mk(1, "first"));
        save_chat(dir.path(), &mut chat).unwrap();

        let chat = load_chat(dir.path(), &chat.id).unwrap().unwrap();
        assert_eq!(chat.messages[0].text, "first");
        assert!(chat.messages[0].id.starts_with("legacy-"));
        let chat2 = load_chat(dir.path(), &chat.id).unwrap().unwrap();
        assert_eq!(chat.messages[0].id, chat2.messages[0].id);
    }

    #[test]
    fn divergent_appends_merge_without_duplicates() {
        // The joy-yaml driver unions messages by id: simulate the merge.
        let base = "id: c\ntitle: T\ncreated_by: a@x\ncreated: 2026-07-05T02:00:00Z\nupdated: 2026-07-05T02:00:00Z\nparticipants:\n- a@x\nmessages:\n- id: m1\n  at: 2026-07-05T02:00:01Z\n  author: a@x\n  text: hello\n";
        let ours = "id: c\ntitle: T\ncreated_by: a@x\ncreated: 2026-07-05T02:00:00Z\nupdated: 2026-07-05T02:00:02Z\nparticipants:\n- a@x\nmessages:\n- id: m1\n  at: 2026-07-05T02:00:01Z\n  author: a@x\n  text: hello\n- id: m2\n  at: 2026-07-05T02:00:02Z\n  author: a@x\n  text: ours\n";
        let theirs = "id: c\ntitle: T\ncreated_by: a@x\ncreated: 2026-07-05T02:00:00Z\nupdated: 2026-07-05T02:00:03Z\nparticipants:\n- a@x\nmessages:\n- id: m1\n  at: 2026-07-05T02:00:01Z\n  author: a@x\n  text: hello\n- id: m3\n  at: 2026-07-05T02:00:03Z\n  author: b@x\n  text: theirs\n";
        let merged = joy_core::merge::merge_yaml_doc(base, ours, theirs).unwrap();
        let chat: joy_chat::model::chat::Chat = serde_yaml_ng::from_str(&merged).unwrap();
        let ids: Vec<&str> = chat.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        assert!(ids.contains(&"m2") && ids.contains(&"m3"));
    }

    #[test]
    fn error_kind_round_trips() {
        let dir = repo();
        let mut chat = open_chat(dir.path(), vec![MemberRef::new("a@x")], None, now()).unwrap();
        append_kind_with_id(
            dir.path(),
            &mut chat,
            MemberRef::new("a@x"),
            "joy auth failed: not implemented",
            MessageKind::Error,
            now(),
            None,
        )
        .unwrap();
        let loaded = load_chat(dir.path(), &chat.id).unwrap().unwrap();
        assert_eq!(loaded.messages[0].kind, MessageKind::Error);
    }
}

#[cfg(test)]
mod joy_id_tests {
    use super::*;

    #[test]
    fn counters_climb_and_the_suffix_comes_from_the_opaque_id() {
        let first = next_joy_id("MPS-CHAT-", &[], "2902d005c323929221263104f8aac38a");
        assert!(first.starts_with("MPS-CHAT-0001-"), "{first}");
        assert_eq!(first.len(), "MPS-CHAT-0001-AB".len());
        let taken = vec![
            first.clone(),
            "MPS-CHAT-0007-11".into(),
            "OTHER-CHAT-0099-00".into(),
        ];
        let next = next_joy_id("MPS-CHAT-", &taken, "f3cc2ba56e76a9606e946b2d71696cfd");
        assert!(next.starts_with("MPS-CHAT-0008-"), "{next}");
        let again = next_joy_id("MPS-CHAT-", &[], "2902d005c323929221263104f8aac38a");
        assert_eq!(again, first);
        assert_ne!(next[14..], first[14..]);
    }
}
