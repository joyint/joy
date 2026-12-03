// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The chat model (git-native, JOY-01F1). A chat is `.joy/chats/<id>.yaml`:
//! its participants (member refs), the ACP session ids of participating AI
//! members (so an AI's thread survives restarts), per-delegator
//! interaction-level overrides (ADR JAPP-00F3-E8, revised by JI-0166-D8),
//! and the messages. The repo is the source of truth; any real-time
//! delivery layer (platform pub/sub) is an optimization, never the data
//! home.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use joy_model::InteractionLevel;
use joy_model::MemberRef;

/// What kind of chat this is (JOY-01F4). `Team` is a member-created
/// chat of the whole project; `Direct` a 1:1. `General` is only read:
/// joy created it once as the fixed team-wide chat and creates it no more
/// (JOY-02F0-CE); every rule treats it as a team chat until the dated
/// migration JOY-02F1-A6 rewrites it and this variant goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatKind {
    General,
    #[default]
    Team,
    Direct,
}

/// Message kinds: `Text` is a member message; `Notice` is a system line
/// ("@xy left", "@xy was added"), rendered centered and muted; `Error`
/// persists a failed command's answer (the yellow box) so a call never
/// stands answerless after a reload (operator rule, 2026-07-05); `Tool`
/// is a tool's own persisted answer (JAPP-010D-B0): the frozen result
/// snapshot of a command, never attributed to a person on render.
/// `Turn` is a RUNNING AI turn (JP-0134-48, Horst 2026-09-10): written
/// by the client that runs the turn the moment it starts, under the id
/// the reply will carry, so every participant and every reload sees the
/// answer's place taken; `turn_ms` is its heartbeat (the wall time the
/// running client last reported, JAPP-0268-E8: `at` stays the moment the
/// turn was requested, so the chat does not move in the rail while the
/// turn runs). The reply, the reply-less record or the notice replaces
/// it by the same id with `at` = its landing time (the settled copy wins
/// in the fold); a marker nobody replaces is a turn nobody waited for,
/// and the room says so. It never addresses anyone and never enters a
/// prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MessageKind {
    #[default]
    Text,
    Notice,
    Error,
    Tool,
    Turn,
}

/// One typed content part of a message (JOY-024C-97). The message's
/// `text` field stays the markdown backbone; parts carry what a turn
/// produced beyond that text. Binary payloads never sit in the message
/// itself: `attachment` names a sealed blob stored next to the message
/// in the chats ref, addressed per part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "part", rename_all = "kebab-case")]
pub enum MessagePart {
    /// An additional text block (e.g. an agent's secondary text output).
    Text { text: String },
    Image {
        mime: String,
        attachment: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        label: String,
    },
    Audio {
        mime: String,
        attachment: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        label: String,
    },
    /// An embedded resource: content that travels with the chat.
    Resource {
        mime: String,
        attachment: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        label: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        uri: String,
    },
    /// A link to a resource that lives elsewhere; nothing embedded.
    ResourceLink {
        uri: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        label: String,
    },
}

impl MessagePart {
    /// The sealed attachment this part references, if it embeds one.
    pub fn attachment(&self) -> Option<&str> {
        match self {
            Self::Image { attachment, .. }
            | Self::Audio { attachment, .. }
            | Self::Resource { attachment, .. } => Some(attachment),
            Self::Text { .. } | Self::ResourceLink { .. } => None,
        }
    }

    /// A short human word for the part's kind (CLI and log rendering).
    pub fn kind_word(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Image { .. } => "image",
            Self::Audio { .. } => "audio",
            Self::Resource { .. } => "resource",
            Self::ResourceLink { .. } => "link",
        }
    }
}

/// One message in a chat. The author is a member ref and resolves for
/// display via the no-raw-ID rule.
///
/// `id` is the channel's exact identity (ADR JAPP-00C9): the CLIENT mints
/// it (UUIDv7) the moment the message is written, it persists in the
/// file, and every delivery path dedupes on it — no timestamp
/// heuristics. Messages from before the channel load without one and get
/// a deterministic synthetic id (same on every client).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub at: DateTime<Utc>,
    pub author: MemberRef,
    pub text: String,
    #[serde(default, skip_serializing_if = "is_default_kind")]
    pub kind: MessageKind,
    /// AI replies: the human whose delegation this turn ran under —
    /// PERSISTED so the attribution survives reloads (operator rule).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_by: Option<String>,
    /// AI replies: wall time of the turn in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ms: Option<u32>,
    /// AI replies: number of tool steps the turn took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_steps: Option<u32>,
    /// Tool messages (JAPP-010D-B0): which tool answered, e.g. "/joy".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Tool messages: the frozen result snapshot, an opaque versioned
    /// JSON string minted by the sending client at completion time. The
    /// view NEVER reconstructs a result from the live store (a later
    /// reconstruction shows different content and breaks the discussion
    /// that referred to it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
    /// AI replies: the turn's activity details (thinking, tool steps,
    /// answered permissions) as an opaque versioned JSON string — the
    /// collapsed block must survive a reload like the text (operator
    /// decision 2026-07-16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    /// Typed content beyond the text backbone (JOY-024C-97). Absent on
    /// every message from before parts existed; the default keeps those
    /// loading unchanged (read-side tolerance, ADR JOY-0244-9E).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<MessagePart>,
    /// AI turns: which attempt at this turn the message is (JAPP-0145-DB,
    /// retry). The first attempt is 0 and stays unwritten; a retry writes
    /// its outcome under the SAME id with the next attempt, and the fold
    /// prefers the higher attempt over the richer copy, so a short second
    /// answer replaces a long first failure on every device.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub attempt: u32,
    /// Notices of an AI turn that did not run: why, as one kebab-case
    /// word the client turns into its short head (the text is the
    /// details). The words are joy-ai's `turn_engine::reason`. A string,
    /// not an enum: a reader that does not know a word keeps the message
    /// and shows the text, as it does for every message without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl ChatMessage {
    /// The deterministic fallback id for pre-channel messages: every
    /// client derives the SAME id from the message's content.
    pub fn synthetic_id(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(self.at.to_rfc3339().as_bytes());
        hasher.update(b"|");
        hasher.update(self.author.id().as_bytes());
        hasher.update(b"|");
        hasher.update(self.text.as_bytes());
        let digest = hasher.finalize();
        format!("legacy-{}", hex::encode(&digest[..12]))
    }
}

fn is_default_kind(kind: &MessageKind) -> bool {
    *kind == MessageKind::Text
}

fn is_default_chat_kind(kind: &ChatKind) -> bool {
    *kind == ChatKind::Team
}

/// A persistent chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chat {
    /// Short, stable id (also the file stem).
    pub id: String,
    #[serde(default, skip_serializing_if = "is_default_chat_kind")]
    pub kind: ChatKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<MemberRef>,
    /// Set by delete-for-all: the chat stays readable but frozen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// Members who locally dismissed a delete-for-all chat; once it covers
    /// every participant the file is garbage-collected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_for: Vec<MemberRef>,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    /// Everyone in the chat (humans and AI members).
    pub participants: Vec<MemberRef>,
    /// ACP session id per participating AI member (keyed by member id),
    /// so the AI-side conversation thread survives restarts.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "joy_model::migrations::ai_member_name::de_map"
    )]
    pub ai_sessions: BTreeMap<String, String>,
    /// Per-delegator interaction-level overrides (ADR JAPP-00F3-E8 as
    /// revised by JI-0166-D8 §5): outer key = AI participant member id,
    /// inner key = delegating member id (at-rest form), value = the level
    /// that delegator's turns run under in THIS chat. Nested maps rather
    /// than a composite key so the YAML merge unions entries per
    /// delegator. Plain `String` keys on purpose: `MemberRef`'s Serialize
    /// is presentation-aware (see [`ai_sessions`](Self::ai_sessions)).
    /// Resolve a turn's actual level with
    /// [`crate::model::interaction::effective_level`]; the ACP agent mode
    /// is derived from it one-way and never stored. The `modes` alias and
    /// the compat deserializer read pre-2.0 blobs that still carry agent
    /// modes.
    #[serde(
        default,
        rename = "interaction-levels",
        alias = "modes",
        deserialize_with = "crate::model::interaction::de_level_nested_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub interaction_levels: BTreeMap<String, BTreeMap<String, InteractionLevel>>,
    /// Per-member read watermark (ADR JAPP-002A-30, sealed read markers):
    /// member id -> the instant up to which they have read. Held IN the
    /// chat (a sealed `Read` event per advance), never a server-side DB, so
    /// a desktop clone carries its own markers. A member's EFFECTIVE
    /// watermark also advances to their own last authored message (you have
    /// read what you wrote); use [`Chat::effective_watermark`].
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "joy_model::migrations::ai_member_name::de_map"
    )]
    pub read_markers: BTreeMap<String, DateTime<Utc>>,
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
    /// The ADR-027 id people address the chat by (`MPS-CHAT-0001-AB`,
    /// JOY-026B-E7): counter per project, suffix from the opaque id. The
    /// opaque `id` stays the storage key. None only on a chat written
    /// before the numbering; the store backfills it on the next load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joy_id: Option<String>,
}

impl Chat {
    pub fn new(id: impl Into<String>, participants: Vec<MemberRef>, now: DateTime<Utc>) -> Self {
        Self {
            id: id.into(),
            kind: ChatKind::Team,
            title: None,
            joy_id: None,
            subtitle: None,
            created_by: None,
            read_only: false,
            deleted_for: Vec::new(),
            created: now,
            updated: now,
            participants,
            ai_sessions: BTreeMap::new(),
            interaction_levels: BTreeMap::new(),
            read_markers: BTreeMap::new(),
            messages: Vec::new(),
        }
    }

    /// The instant up to which `member` has read: the max of their sealed
    /// read watermark and their own last authored message (you have read
    /// what you wrote). `None` if they have neither read nor written.
    pub fn effective_watermark(&self, member: &str) -> Option<DateTime<Utc>> {
        let explicit = self.read_markers.get(member).copied();
        let authored = self
            .messages
            .iter()
            .filter(|m| m.author.id() == member)
            .map(|m| m.at)
            .max();
        explicit.into_iter().chain(authored).max()
    }

    /// The participant member ids (humans AND AI) who have read `msg`:
    /// their effective watermark is at or past the message instant. A
    /// turn's outcome lands with `at` = its landing time (JAPP-0268-E8),
    /// so `at` alone is the clock here: nobody is "past" a reply that
    /// landed after they last read the chat.
    pub fn read_by(&self, msg: &ChatMessage) -> Vec<String> {
        self.participants
            .iter()
            .map(|p| p.id().to_string())
            .filter(|id| self.effective_watermark(id).is_some_and(|w| w >= msg.at))
            .collect()
    }

    /// How many messages `member` has not yet read: those strictly after
    /// their effective watermark (an unread message is one they neither
    /// wrote nor have marked read past).
    pub fn unread_count(&self, member: &str) -> usize {
        let watermark = self.effective_watermark(member);
        self.messages
            .iter()
            .filter(|m| watermark.is_none_or(|w| m.at > w))
            .count()
    }

    /// The stored per-chat interaction-level override for the
    /// (`agent`, `delegator`) member-id pair, if any. Feed the result to
    /// [`crate::model::interaction::effective_level`].
    pub fn interaction_level_override(
        &self,
        agent: &str,
        delegator: &str,
    ) -> Option<InteractionLevel> {
        self.interaction_levels
            .get(agent)
            .and_then(|per_delegator| per_delegator.get(delegator))
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_map_round_trips_and_is_skipped_when_empty() {
        let now = "2026-07-11T00:00:00Z".parse().unwrap();
        let mut chat = Chat::new("c", vec![MemberRef::new("horst@example.com")], now);
        let yaml = serde_yaml_ng::to_string(&chat).unwrap();
        assert!(
            !yaml.contains("interaction-levels"),
            "empty map must not serialize"
        );

        chat.interaction_levels
            .entry("claude".to_string())
            .or_default()
            .insert("horst@example.com".to_string(), InteractionLevel::Confirmed);
        let yaml = serde_yaml_ng::to_string(&chat).unwrap();
        assert!(yaml.contains("interaction-levels:"));
        assert!(yaml.contains("confirmed"), "level names on the wire");

        let back: Chat = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, chat);
        assert_eq!(
            back.interaction_level_override("claude", "horst@example.com"),
            Some(InteractionLevel::Confirmed)
        );
        assert_eq!(
            back.interaction_level_override("claude", "geordi@example.org"),
            None
        );
        assert_eq!(
            back.interaction_level_override("copilot", "horst@example.com"),
            None
        );
    }

    #[test]
    fn legacy_modes_map_reads_as_levels() {
        // A pre-2.0 sealed blob carries `modes:` with agent-mode names;
        // deserialization maps it and the next persist writes level names.
        let yaml = "id: c\ncreated: 2026-07-11T00:00:00Z\nupdated: 2026-07-11T00:00:00Z\n\
                    participants:\n  - horst@example.com\nmodes:\n  claude:\n    \
                    horst@example.com: accept-edits\n    geordi@example.org: plan\n";
        let chat: Chat = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(
            chat.interaction_level_override("claude", "horst@example.com"),
            Some(InteractionLevel::Confirmed)
        );
        assert_eq!(
            chat.interaction_level_override("claude", "geordi@example.org"),
            Some(InteractionLevel::Proposing)
        );
        let rewritten = serde_yaml_ng::to_string(&chat).unwrap();
        assert!(rewritten.contains("interaction-levels:"));
        assert!(!rewritten.contains("accept-edits"));
    }

    /// A notice's reason rides the message as one word and survives the
    /// round trip; a message from before it reads without one and writes
    /// no empty field back.
    #[test]
    fn a_notice_reason_round_trips_and_old_messages_read_without_it() {
        let json = r#"{"id":"t1","at":"2026-12-01T00:00:00Z","author":"vibe",
            "text":"@vibe has no API key for Ada. Settings → AI members.",
            "kind":"notice","reason":"no-key"}"#;
        let msg: ChatMessage = serde_json::from_str(json).unwrap();
        assert_eq!(msg.kind, MessageKind::Notice);
        assert_eq!(msg.reason.as_deref(), Some("no-key"));
        let back = serde_json::to_value(&msg).unwrap();
        assert_eq!(back["reason"], "no-key");
        let yaml: ChatMessage =
            serde_yaml_ng::from_str(&serde_yaml_ng::to_string(&msg).unwrap()).unwrap();
        assert_eq!(yaml, msg);

        let old = r#"{"id":"t0","at":"2026-11-01T00:00:00Z","author":"vibe",
            "text":"@vibe is not delegated by Ada. Settings → AI members.","kind":"notice"}"#;
        let msg: ChatMessage = serde_json::from_str(old).unwrap();
        assert_eq!(msg.reason, None);
        let back = serde_json::to_value(&msg).unwrap();
        assert!(back.get("reason").is_none(), "{back}");
    }

    #[test]
    fn read_by_and_unread_use_watermark_and_authorship() {
        let now: DateTime<Utc> = "2026-07-11T00:00:00Z".parse().unwrap();
        let mut chat = Chat::new(
            "c",
            vec![
                MemberRef::new("a@e"),
                MemberRef::new("b@e"),
                MemberRef::new("v"),
            ],
            now,
        );
        let mk = |sec: u32, who: &str| ChatMessage {
            id: format!("m{sec}"),
            at: format!("2026-07-11T00:00:0{sec}Z").parse().unwrap(),
            author: MemberRef::new(who),
            text: "x".into(),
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
        chat.messages = vec![mk(1, "a@e"), mk(2, "b@e"), mk(3, "v")];
        // b@e has an explicit read marker up to t2; a@e and the AI only have
        // authorship (a authored t1, the AI authored the last at t3).
        chat.read_markers.insert("b@e".into(), chat.messages[1].at);

        // effective watermark = max(explicit, own last authored)
        assert_eq!(chat.effective_watermark("a@e"), Some(chat.messages[0].at));
        assert_eq!(chat.effective_watermark("b@e"), Some(chat.messages[1].at));
        assert_eq!(chat.effective_watermark("v"), Some(chat.messages[2].at));

        // only the AI (author of the last, t3) has read the latest message
        let last = chat.messages.last().unwrap().clone();
        assert_eq!(chat.read_by(&last), vec!["v".to_string()]);

        // unread = messages strictly after the effective watermark
        assert_eq!(chat.unread_count("a@e"), 2); // m2, m3
        assert_eq!(chat.unread_count("b@e"), 1); // m3
        assert_eq!(chat.unread_count("v"), 0);
    }
}
