// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Opening and sealing a chat: the two operations that need a key. The seam the
//! app runs in its webview. Storage hands over what it holds for a chat
//! ([`Sealed`]) plus the reader's seed; [`open`] returns the chat. [`seal`]
//! turns the edited chat into new slots and blobs that storage writes without
//! seeing a key. The epoch DAG, coverage bookkeeping and delta live here, not
//! in the git layer.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use joy_crypt::identity::PublicKey;
use sha2::{Digest, Sha256};

use crate::chat_events::{self, ChatEvent};
use crate::chat_seal;
use crate::chat_wrap::{self, ContentKey, SLOT_LEN};
use crate::error::ChatError;
use crate::model::chat::Chat;

/// What storage holds for ONE chat: the anonymous key slots and the sealed
/// event blobs, as bytes. Their names are derived from the bytes
/// ([`chat_wrap::slot_id`], [`chat_seal::rid`]), so the two sides never
/// have to agree on anything but the content itself.
#[derive(Debug, Default, Clone)]
pub struct Sealed {
    pub slots: Vec<Vec<u8>>,
    pub blobs: Vec<Vec<u8>>,
}

/// A chat as a reader who holds a key sees it, plus what that reader needs
/// to seal a change onto it without losing anyone else's.
#[derive(Debug, Clone)]
pub struct Opened {
    pub chat: Chat,
    /// Every event the reader could open. A foreign epoch stays sealed and
    /// is simply absent, never an error.
    pub events: Vec<ChatEvent>,
    /// The content keys this reader holds, by epoch.
    pub epoch_keys: BTreeMap<String, ContentKey>,
}

/// New bytes a save produces: name -> content, for slots and for blobs.
/// Storage unions them with what it already has; an unchanged save
/// produces nothing, which is what makes a re-save add no git objects.
#[derive(Debug, Default, Clone)]
pub struct Write {
    pub slots: Vec<(String, Vec<u8>)>,
    pub blobs: Vec<(String, Vec<u8>)>,
    /// Sealed attachment blobs, stored under `att/` next to the message log;
    /// message parts reference them by name.
    pub attachments: Vec<(String, Vec<u8>)>,
}

impl Write {
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty() && self.blobs.is_empty() && self.attachments.is_empty()
    }
}

/// One member of the project as far as sealing is concerned: their id and
/// the identity key on record. A member without a key cannot be a
/// recipient, and is simply absent here.
#[derive(Debug, Clone)]
pub struct Member {
    pub id: String,
    pub verify_key: PublicKey,
}

/// Who a chat's key must reach: its participants, or every project member when
/// the list is empty (team chats, old General chats). Storage and the webview
/// both call this one rule, or the same chat would be sealed for different
/// people depending on who saved it.
pub fn recipients(chat: &Chat, members: &[Member]) -> Vec<(String, PublicKey)> {
    use crate::model::chat::ChatKind;
    let everyone =
        chat.participants.is_empty() && matches!(chat.kind, ChatKind::General | ChatKind::Team);
    let wanted: Vec<String> = if everyone {
        members.iter().map(|m| m.id.clone()).collect()
    } else {
        chat.participants
            .iter()
            .map(|p| p.id().to_string())
            .collect()
    };
    wanted
        .into_iter()
        .filter_map(|id| {
            members
                .iter()
                .find(|m| m.id == id)
                .map(|m| (id, m.verify_key.clone()))
        })
        .collect()
}

/// Open what storage holds for a chat with one reader's seed.
///
/// A reader who holds no slot gets an [`Opened`] with no events; the
/// caller treats that as "not for me", never as an error, because a chat
/// must not reveal that it exists to someone outside it.
pub fn open(cid: &str, sealed: &Sealed, seed: &[u8; 32]) -> Opened {
    let x = chat_wrap::x25519_secret(seed);
    let epoch_keys = chat_wrap::resolve_epoch_keys(cid, &x, sealed.slots.iter().map(|s| &s[..]));
    let events = chat_seal::open_events(sealed.blobs.iter().map(|b| b.as_slice()), &epoch_keys);
    let created = created_of(&events).unwrap_or_else(Utc::now);
    let chat = chat_events::fold(cid, created, &events);
    Opened {
        chat,
        events,
        epoch_keys,
    }
}

/// Seal raw attachment bytes under the ACTIVE epoch's content key when the
/// reader holds it. Returns the content-addressed attachment name (the part's
/// `attachment` value) and the sealed bytes; the caller stores the blob and
/// puts the name into a [`crate::model::chat::MessagePart`]. Refuses above
/// [`chat_seal::MAX_ATTACHMENT_BYTES`].
pub fn seal_attachment(
    cid: &str,
    opened: &Opened,
    bytes: &[u8],
) -> Result<(String, Vec<u8>), ChatError> {
    let epoch = active_epoch(&opened.events)
        .or_else(|| opened.epoch_keys.keys().next_back().cloned())
        .ok_or_else(|| ChatError::auth("no epoch to seal the attachment under"))?;
    let ck = opened
        .epoch_keys
        .get(&epoch)
        .ok_or_else(|| ChatError::auth("active epoch key not held"))?;
    let blob = chat_seal::seal_attachment(cid, &epoch, ck, bytes)?;
    Ok((chat_seal::rid(&blob), blob))
}

/// Open a sealed attachment with the keys of an opened chat. `None` is
/// "not for me" (foreign epoch, tampered), never an error.
pub fn open_attachment(opened: &Opened, blob: &[u8]) -> Option<Vec<u8>> {
    chat_seal::open_attachment(blob, &opened.epoch_keys)
}

/// Seal the change from `opened.chat` to `next` for `recipients`, (member id,
/// verify_key) for everyone the chat is for, read from the project by the
/// caller. An empty list is refused. The reader's own view is the baseline, so
/// two writers who cannot see each other's epochs still converge: the events
/// are a CRDT and storage unions the blobs.
pub fn seal(
    cid: &str,
    opened: &Opened,
    next: &Chat,
    recipients: &[(String, PublicKey)],
    seed: &[u8; 32],
) -> Result<Write, ChatError> {
    if recipients.is_empty() {
        return Err(ChatError::auth(
            "no participant with an identity key; chat stays ephemeral",
        ));
    }
    let writer_tag = writer_tag(seed);
    let cov = coverage(&opened.events);
    let mut epoch_keys = opened.epoch_keys.clone();
    let mut new_events: Vec<(String, ChatEvent)> = Vec::new();
    let mut new_slots: Vec<[u8; SLOT_LEN]> = Vec::new();

    let mut active = active_epoch(&opened.events);
    if active.is_none() {
        let e0 = chat_wrap::new_epoch_id();
        let ck0 = chat_wrap::new_content_key();
        epoch_keys.insert(e0.clone(), ck0);
        new_events.push((
            e0.clone(),
            ChatEvent::Epoch {
                epoch_id: e0.clone(),
                parents: Vec::new(),
                created: chat_events::hlc_at(next.created),
                reason: "init".into(),
            },
        ));
        active = Some(e0);
    }
    let recip_ids: BTreeSet<&str> = recipients.iter().map(|(m, _)| m.as_str()).collect();
    let mut active = active.expect("active epoch set");
    let removed = cov
        .keys()
        .any(|(e, m)| e == &active && !recip_ids.contains(m.as_str()));
    // A recipient is on record in the active epoch only under a key that is no
    // longer theirs, above all an invitation's key after the member redeemed
    // and holds their own. That key is retired here, whoever writes next: later
    // writes use a new epoch the one-time password never opens, and the member
    // reads older ones under their own key.
    let retired = recipients.iter().any(|(member, vk)| {
        cov.get(&(active.clone(), member.clone()))
            .is_some_and(|vks| !vks.contains(&vk.to_hex()))
    });
    if removed || retired {
        let en = chat_wrap::new_epoch_id();
        let ckn = chat_wrap::new_content_key();
        epoch_keys.insert(en.clone(), ckn);
        new_events.push((
            en.clone(),
            ChatEvent::Epoch {
                epoch_id: en.clone(),
                parents: vec![active.clone()],
                created: chat_events::now_hlc(),
                reason: "rotate".into(),
            },
        ));
        active = en;
    }
    let ck_active = *epoch_keys
        .get(&active)
        .ok_or_else(|| ChatError::auth("active epoch key missing"))?;

    let is_covered = |cov: &BTreeMap<(String, String), BTreeSet<String>>,
                      pending: &[(String, ChatEvent)],
                      epoch: &str,
                      member: &str,
                      vk_hex: &str|
     -> bool {
        if cov
            .get(&(epoch.to_string(), member.to_string()))
            .is_some_and(|s| s.contains(vk_hex))
        {
            return true;
        }
        pending.iter().any(|(_, ev)| {
            matches!(ev, ChatEvent::Cover { epoch_id, member: m, vk_hex: v }
                if epoch_id == epoch && m == member && v == vk_hex)
        })
    };
    let grant = |epoch: &str,
                 ck: &ContentKey,
                 member: &str,
                 vk: &PublicKey,
                 ne: &mut Vec<(String, ChatEvent)>,
                 ns: &mut Vec<[u8; SLOT_LEN]>|
     -> Result<(), ChatError> {
        let vk_hex = vk.to_hex();
        if is_covered(&cov, ne, epoch, member, &vk_hex) {
            return Ok(());
        }
        ns.push(chat_wrap::anon_wrap_slot(cid, epoch, ck, vk)?);
        ne.push((
            epoch.to_string(),
            ChatEvent::Cover {
                epoch_id: epoch.to_string(),
                member: member.to_string(),
                vk_hex,
            },
        ));
        Ok(())
    };

    for (member, vk) in recipients {
        grant(
            &active,
            &ck_active,
            member,
            vk,
            &mut new_events,
            &mut new_slots,
        )?;
        let vk_hex = vk.to_hex();
        let held: Vec<String> = cov
            .keys()
            .filter(|(_, m)| m == member)
            .map(|(e, _)| e.clone())
            .collect();
        for e in held {
            if let Some(ck) = epoch_keys.get(&e) {
                if !is_covered(&cov, &new_events, &e, member, &vk_hex) {
                    grant(&e, ck, member, vk, &mut new_events, &mut new_slots)?;
                }
            }
        }
    }

    for ev in chat_events::diff(&opened.chat, next, &writer_tag) {
        new_events.push((active.clone(), ev));
    }

    let mut write = Write::default();
    for slot in &new_slots {
        write.slots.push((chat_wrap::slot_id(slot), slot.to_vec()));
    }
    for (epoch, ev) in &new_events {
        let ck = epoch_keys
            .get(epoch)
            .ok_or_else(|| ChatError::auth("seal epoch key missing"))?;
        let blob = chat_seal::seal_event(cid, epoch, ck, ev)?;
        write.blobs.push((chat_seal::rid(&blob), blob));
    }
    Ok(write)
}

/// Seal a chat for the members it is for right now, without changing a word: on
/// invitation (a slot for the invitation's key) and on redemption (with the
/// invitation's seed, for the member's own key). `None` when `seed` opens
/// nothing of this chat or nobody with a key is a recipient; if all recipients
/// already hold a slot the [`Write`] is empty.
pub fn reseal(
    cid: &str,
    sealed: &Sealed,
    members: &[Member],
    seed: &[u8; 32],
) -> Result<Option<Write>, ChatError> {
    let opened = open(cid, sealed, seed);
    if opened.epoch_keys.is_empty() {
        return Ok(None);
    }
    let recipients = recipients(&opened.chat, members);
    if recipients.is_empty() {
        return Ok(None);
    }
    let next = opened.chat.clone();
    seal(cid, &opened, &next, &recipients, seed).map(Some)
}

/// The content key of one epoch as this seed resolves it. Used where a
/// caller needs to read a specific epoch rather than the whole chat.
pub fn epoch_key(cid: &str, sealed: &Sealed, seed: &[u8; 32], epoch: &str) -> Option<ContentKey> {
    let x = chat_wrap::x25519_secret(seed);
    chat_wrap::resolve_epoch_keys(cid, &x, sealed.slots.iter().map(|s| &s[..]))
        .get(epoch)
        .copied()
}

fn created_of(events: &[ChatEvent]) -> Option<DateTime<Utc>> {
    events
        .iter()
        .filter_map(|e| match e {
            ChatEvent::Epoch { created, .. } => Some(*created),
            _ => None,
        })
        .min()
        .map(chat_events::hlc_to_datetime)
}

/// The active epoch id: the tip (an epoch no other epoch lists as a
/// parent) with the greatest `(created, id)`. Falls back to the greatest
/// epoch overall if the DAG has no clean tip.
fn active_epoch(events: &[ChatEvent]) -> Option<String> {
    let mut created: BTreeMap<&str, chat_events::Hlc> = BTreeMap::new();
    let mut children: BTreeSet<&str> = BTreeSet::new();
    for e in events {
        if let ChatEvent::Epoch {
            epoch_id,
            parents,
            created: c,
            ..
        } = e
        {
            created.insert(epoch_id.as_str(), *c);
            for p in parents {
                children.insert(p.as_str());
            }
        }
    }
    if created.is_empty() {
        return None;
    }
    let pick = |ids: Vec<&str>| -> Option<String> {
        ids.into_iter()
            .max_by(|a, b| created.get(a).cmp(&created.get(b)).then_with(|| a.cmp(b)))
            .map(str::to_string)
    };
    let tips: Vec<&str> = created
        .keys()
        .copied()
        .filter(|id| !children.contains(id))
        .collect();
    if !tips.is_empty() {
        pick(tips)
    } else {
        pick(created.keys().copied().collect())
    }
}

/// (epoch_id, member) -> the set of verify_keys the CK was wrapped for.
/// A key change adds a second vk for the same (epoch, member); a reader
/// holding either opens it.
fn coverage(events: &[ChatEvent]) -> BTreeMap<(String, String), BTreeSet<String>> {
    let mut cov: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for e in events {
        if let ChatEvent::Cover {
            epoch_id,
            member,
            vk_hex,
        } = e
        {
            cov.entry((epoch_id.clone(), member.clone()))
                .or_default()
                .insert(vk_hex.clone());
        }
    }
    cov
}

/// A stable, opaque per-writer tag for LWW tiebreaks: `sha256(verify_key)`
/// truncated. Sealed with each event, so it leaks nothing.
fn writer_tag(seed: &[u8; 32]) -> String {
    let vk = joy_crypt::identity::Keypair::from_seed(seed)
        .public_key()
        .to_hex();
    hex::encode(&Sha256::digest(vk.as_bytes())[..6])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::chat::{ChatKind, ChatMessage, MessageKind};
    use joy_model::MemberRef;

    const CID: &str = "0123456789abcdef0123456789abcdef";

    fn kp(seed: u8) -> joy_crypt::identity::Keypair {
        joy_crypt::identity::Keypair::from_seed(&[seed; 32])
    }

    fn member(id: &str, seed: u8) -> Member {
        Member {
            id: id.to_string(),
            verify_key: kp(seed).public_key(),
        }
    }

    /// What storage does with a save: union the new bytes in.
    fn store(sealed: &mut Sealed, write: Write) {
        for (_name, bytes) in write.slots {
            sealed.slots.push(bytes);
        }
        for (_name, bytes) in write.blobs {
            sealed.blobs.push(bytes);
        }
    }

    fn line(id: &str, author: &str, text: &str) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            at: Utc::now(),
            author: MemberRef::new(author),
            text: text.to_string(),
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
        }
    }

    #[test]
    fn an_addressed_ai_reads_the_line_that_addressed_it() {
        // A chat that belongs to one person, then a line that addresses an AI.
        // The client takes the AI along as a participant when it seals, and
        // from that moment the AI's own key opens the chat. Without the
        // participant it opens nothing and answers nothing.
        let horst = [1u8; 32];
        let vibe = [2u8; 32];
        let members = vec![member("horst@example.com", 1), member("vibe", 2)];

        let mut stored = Sealed::default();
        let mut chat = Chat::new(CID, vec![MemberRef::new("horst@example.com")], Utc::now());
        chat.kind = ChatKind::Direct;

        let opened = open(CID, &stored, &horst);
        chat.messages
            .push(line("m1", "horst@example.com", "nur ich"));
        let write = seal(CID, &opened, &chat, &recipients(&chat, &members), &horst).unwrap();
        store(&mut stored, write);

        assert!(open(CID, &stored, &vibe).chat.messages.is_empty());

        let opened = open(CID, &stored, &horst);
        let mut next = opened.chat.clone();
        next.participants.push(MemberRef::new("vibe"));
        next.messages
            .push(line("m2", "horst@example.com", "@vibe ping"));
        let write = seal(CID, &opened, &next, &recipients(&next, &members), &horst).unwrap();
        store(&mut stored, write);

        let seen = open(CID, &stored, &vibe).chat;
        assert!(
            seen.messages.iter().any(|m| m.text == "@vibe ping"),
            "the addressed AI must read the line that addressed it: {:?}",
            seen.messages.iter().map(|m| &m.text).collect::<Vec<_>>()
        );
    }

    /// A chat sealed while an AI member went by its legacy form, opened now:
    /// the member is in it ONCE, under its name, with its session. A line
    /// addressing it adds nobody, and the write keeps the chat's key (coverage
    /// under the legacy form would count as someone who left and rotate the key
    /// on every write).
    #[test]
    fn a_chat_sealed_under_an_ai_members_legacy_form_holds_it_once_and_keeps_its_key() {
        let horst = [1u8; 32];
        let vibe = [2u8; 32];
        let members = vec![member("horst@example.com", 1), member("vibe", 2)];
        let ais = |chat: &Chat| -> Vec<String> {
            chat.participants
                .iter()
                .map(|p| p.id().to_string())
                .filter(|id| joy_model::is_ai_member(id))
                .collect()
        };

        let mut chat = Chat::new(
            CID,
            vec![MemberRef::new("horst@example.com"), MemberRef::new("vibe")],
            Utc::now(),
        );
        chat.kind = ChatKind::Team;
        chat.messages.push(line("m1", "vibe", "hallo"));
        chat.ai_sessions.insert("vibe".into(), "acp-42".into());
        let mut today = Sealed::default();
        let write = seal(
            CID,
            &open(CID, &today, &horst),
            &chat,
            &recipients(&chat, &members),
            &horst,
        )
        .unwrap();
        store(&mut today, write);

        // The same events as an older release sealed them: the AI member by its
        // legacy form, wherever an event names it.
        let written = open(CID, &today, &horst);
        let (epoch, ck) = written.epoch_keys.iter().next().expect("one epoch");
        let older = joy_model::migrations::ai_member_name::legacy_form("vibe");
        let mut renamed = 0;
        let mut stored = Sealed {
            slots: today.slots.clone(),
            blobs: written
                .events
                .iter()
                .map(|event| {
                    let yaml = serde_yaml_ng::to_string(event).unwrap();
                    let then = yaml
                        .replace("member: vibe\n", &format!("member: {older}\n"))
                        .replace("author: vibe\n", &format!("author: {older}\n"));
                    if then != yaml {
                        renamed += 1;
                    }
                    chat_seal::seal_plain(CID, epoch, ck, then.as_bytes())
                })
                .collect(),
        };
        assert!(
            renamed >= 4,
            "participant, coverage, session and line: {renamed}"
        );

        let opened = open(CID, &stored, &horst);
        assert_eq!(ais(&opened.chat), ["vibe"]);
        assert_eq!(
            opened.chat.ai_sessions.get("vibe").map(String::as_str),
            Some("acp-42")
        );
        assert_eq!(opened.chat.messages[0].author.id(), "vibe");

        let mut next = opened.chat.clone();
        if !next.participants.iter().any(|p| p.id() == "vibe") {
            next.participants.push(MemberRef::new("vibe"));
        }
        next.messages
            .push(line("m2", "horst@example.com", "@vibe ping"));
        let write = seal(CID, &opened, &next, &recipients(&next, &members), &horst).unwrap();
        assert!(
            write.slots.is_empty(),
            "nobody left the chat, so its key stays as it is"
        );
        store(&mut stored, write);

        let after = open(CID, &stored, &horst).chat;
        assert_eq!(ais(&after), ["vibe"]);
        assert!(open(CID, &stored, &vibe)
            .chat
            .messages
            .iter()
            .any(|m| m.text == "@vibe ping"));
    }

    #[test]
    fn a_member_outside_the_chat_reads_nothing() {
        let horst = [1u8; 32];
        let mate = [3u8; 32];
        let members = vec![
            member("horst@example.com", 1),
            member("mate@example.com", 3),
        ];

        let mut stored = Sealed::default();
        let mut chat = Chat::new(CID, vec![MemberRef::new("horst@example.com")], Utc::now());
        chat.kind = ChatKind::Direct;
        chat.messages
            .push(line("m1", "horst@example.com", "privat"));
        let opened = open(CID, &stored, &horst);
        let write = seal(CID, &opened, &chat, &recipients(&chat, &members), &horst).unwrap();
        store(&mut stored, write);

        let outside = open(CID, &stored, &mate).chat;
        assert!(
            outside.messages.is_empty(),
            "a chat must not leak to a project member who is not in it"
        );
    }

    #[test]
    fn an_empty_participant_list_reaches_every_member() {
        // General/Team convention: no list means everyone, and that
        // already covers an AI member without naming it.
        let members = vec![member("horst@example.com", 1), member("vibe", 2)];
        let mut chat = Chat::new(CID, Vec::new(), Utc::now());
        chat.kind = ChatKind::General;
        let ids: Vec<String> = recipients(&chat, &members)
            .into_iter()
            .map(|(m, _)| m)
            .collect();
        assert_eq!(
            ids,
            vec!["horst@example.com".to_string(), "vibe".to_string()]
        );
    }

    #[test]
    fn a_participant_without_a_key_on_record_is_no_recipient() {
        // A member the project knows no identity key for cannot hold a
        // slot; sealing must not fail over it, it is simply not covered.
        let members = vec![member("horst@example.com", 1)];
        let mut chat = Chat::new(CID, Vec::new(), Utc::now());
        chat.kind = ChatKind::Team;
        chat.participants = vec![
            MemberRef::new("horst@example.com"),
            MemberRef::new("keyless@example.com"),
        ];
        let ids: Vec<String> = recipients(&chat, &members)
            .into_iter()
            .map(|(m, _)| m)
            .collect();
        assert_eq!(ids, vec!["horst@example.com".to_string()]);
    }

    #[test]
    fn sealing_for_nobody_is_refused() {
        let horst = [1u8; 32];
        let chat = Chat::new(CID, vec![MemberRef::new("horst@example.com")], Utc::now());
        let opened = open(CID, &Sealed::default(), &horst);
        assert!(seal(CID, &opened, &chat, &[], &horst).is_err());
    }

    #[test]
    fn a_second_writer_keeps_what_the_first_one_wrote() {
        // Two participants save in turn; the union of their bytes must
        // fold into one chat with both lines, or a message would vanish
        // when two people write at once.
        let horst = [1u8; 32];
        let mate = [3u8; 32];
        let members = vec![
            member("horst@example.com", 1),
            member("mate@example.com", 3),
        ];
        let participants = vec![
            MemberRef::new("horst@example.com"),
            MemberRef::new("mate@example.com"),
        ];

        let mut stored = Sealed::default();
        let mut chat = Chat::new(CID, participants.clone(), Utc::now());
        chat.kind = ChatKind::Team;
        chat.messages.push(line("m1", "horst@example.com", "erste"));
        let opened = open(CID, &stored, &horst);
        let write = seal(CID, &opened, &chat, &recipients(&chat, &members), &horst).unwrap();
        store(&mut stored, write);

        let opened = open(CID, &stored, &mate);
        let mut next = opened.chat.clone();
        next.messages.push(line("m2", "mate@example.com", "zweite"));
        let write = seal(CID, &opened, &next, &recipients(&next, &members), &mate).unwrap();
        store(&mut stored, write);

        let both = open(CID, &stored, &horst).chat;
        let texts: Vec<&str> = both.messages.iter().map(|m| m.text.as_str()).collect();
        assert!(
            texts.contains(&"erste") && texts.contains(&"zweite"),
            "{texts:?}"
        );
    }

    #[test]
    fn saving_the_same_chat_twice_stores_nothing_new() {
        // Content addressing: a save that changes nothing must not add
        // objects, or every poll would grow the repository.
        let horst = [1u8; 32];
        let members = vec![member("horst@example.com", 1)];
        let mut stored = Sealed::default();
        let mut chat = Chat::new(CID, vec![MemberRef::new("horst@example.com")], Utc::now());
        chat.messages
            .push(line("m1", "horst@example.com", "einmal"));
        let opened = open(CID, &stored, &horst);
        let write = seal(CID, &opened, &chat, &recipients(&chat, &members), &horst).unwrap();
        store(&mut stored, write);

        let opened = open(CID, &stored, &horst);
        let again = seal(
            CID,
            &opened,
            &opened.chat.clone(),
            &recipients(&chat, &members),
            &horst,
        )
        .unwrap();
        assert!(again.is_empty(), "a re-save must produce no new bytes");
    }

    /// The invitation's key is retired by whoever writes next once the invited
    /// member holds their own key, not only by the member's own take-over (a
    /// closed tab or failed write can miss it). The one-time password then
    /// opens nothing written after the redemption; the member reads all of it.
    #[test]
    fn an_invitations_key_is_retired_by_whoever_writes_next() {
        let horst = [1u8; 32];
        let invitation = [4u8; 32];
        let own = [5u8; 32];
        let mut chat = Chat::new(CID, vec![], Utc::now());
        chat.kind = ChatKind::Team;
        chat.messages
            .push(line("m1", "horst@example.com", "before"));

        let invited = vec![member("horst@example.com", 1), member("new@example.com", 4)];
        let mut stored = Sealed::default();
        let opened = open(CID, &stored, &horst);
        let write = seal(CID, &opened, &chat, &recipients(&chat, &invited), &horst).unwrap();
        store(&mut stored, write);
        assert_eq!(open(CID, &stored, &invitation).chat.messages.len(), 1);

        let redeemed = vec![member("horst@example.com", 1), member("new@example.com", 5)];
        let opened = open(CID, &stored, &horst);
        let mut next = opened.chat.clone();
        next.messages.push(line("m2", "horst@example.com", "after"));
        let write = seal(CID, &opened, &next, &recipients(&next, &redeemed), &horst).unwrap();
        store(&mut stored, write);

        let texts = |seed: &[u8; 32]| -> Vec<String> {
            open(CID, &stored, seed)
                .chat
                .messages
                .iter()
                .map(|m| m.text.clone())
                .collect()
        };
        assert_eq!(
            texts(&own),
            ["before", "after"],
            "the member reads all of it"
        );
        assert_eq!(
            texts(&invitation),
            ["before"],
            "the password opens nothing new"
        );

        let opened = open(CID, &stored, &horst);
        let mut third = opened.chat.clone();
        third.messages.push(line("m3", "horst@example.com", "more"));
        let write = seal(CID, &opened, &third, &recipients(&third, &redeemed), &horst).unwrap();
        assert!(write.slots.is_empty(), "one rotation, not one per line");
    }

    /// A re-seal changes no word and reaches who the chat is for now;
    /// a seed that opens nothing of the chat writes nothing.
    #[test]
    fn a_reseal_reaches_the_members_of_now_and_changes_no_word() {
        let horst = [1u8; 32];
        let mate = [3u8; 32];
        let mut chat = Chat::new(CID, vec![], Utc::now());
        chat.kind = ChatKind::Team;
        chat.messages.push(line("m1", "horst@example.com", "hallo"));
        let alone = vec![member("horst@example.com", 1)];
        let mut stored = Sealed::default();
        let opened = open(CID, &stored, &horst);
        store(
            &mut stored,
            seal(CID, &opened, &chat, &recipients(&chat, &alone), &horst).unwrap(),
        );

        assert!(reseal(CID, &stored, &alone, &mate).unwrap().is_none());
        let both = vec![
            member("horst@example.com", 1),
            member("mate@example.com", 3),
        ];
        let write = reseal(CID, &stored, &both, &horst).unwrap().unwrap();
        assert!(!write.slots.is_empty());
        store(&mut stored, write);
        let read = open(CID, &stored, &mate).chat;
        assert_eq!(read.messages.len(), 1);
        assert_eq!(read.messages[0].text, "hallo");
        assert!(reseal(CID, &stored, &both, &horst)
            .unwrap()
            .unwrap()
            .is_empty());
    }
}
