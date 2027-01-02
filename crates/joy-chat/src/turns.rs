// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Turn rules for AI members in chats, one implementation for every host. ONE
//! rule decides who a message is for: a message that STARTS with @names is for
//! those members; otherwise it is for whoever spoke last, and nobody else.
//! Since the last human message each AI may post at most
//! [`MAX_AI_TURNS_SINCE_HUMAN`] messages; an address beyond that yields the
//! moderation notice. Whether the SENDER may address the AI (local adapter, API
//! key) is host-specific and checked by the caller.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::model::chat::{Chat, ChatMessage, MessageKind};

/// How many messages one AI may post since the last human message before
/// a human has to moderate on ("ask, then react to the answer").
pub const MAX_AI_TURNS_SINCE_HUMAN: usize = 2;

/// The system line posted when the chain guard trips (notice format). The chain
/// guard is the only home of the rule.
pub const MODERATION_NOTICE: &str = "the AIs paused. A human has to moderate on.";

/// What a host should do for one AI member after a new message landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnDecision {
    /// Run one agent turn and append its reply.
    Respond,
    /// Not addressed (or a notice): stay quiet.
    Silent,
    /// Addressed, but the chain guard tripped: post [`MODERATION_NOTICE`]
    /// (once) instead of a turn.
    NeedsModeration,
}

fn is_ai(id: &str) -> bool {
    joy_model::is_ai_member(id)
}

pub use crate::mentions::{leading_mentions, leads_with_mention, mentions, unknown_mentions};

/// Decide what `ai_member` does about the newest message. Leading @names
/// address exactly those members; with none, the last other speaker is
/// addressed. The FIRST message of a fresh chat has no last speaker, so it
/// needs an @name, which also pulls the AI into the room.
pub fn decide(chat: &Chat, newest: &ChatMessage, ai_member: &str) -> TurnDecision {
    // Only a CONVERSATIONAL text can address an AI (`/` addresses a tool, `@`
    // addresses an actor). Notices, tool results, and persisted errors are
    // never an address: a tool's own answer (kind=Tool) is authored by the
    // human who ran it and must not trigger a turn.
    if newest.kind != MessageKind::Text || newest.author.id() == ai_member {
        return TurnDecision::Silent;
    }
    // A slash line addresses a TOOL, not the room's AI: no implicit turn, and
    // no turn for an @ref used as a command ARGUMENT either (`/joy edit X -A
    // @vibe`).
    if newest.text.trim_start().starts_with('/') {
        return TurnDecision::Silent;
    }
    let participant_ids: Vec<String> = chat
        .participants
        .iter()
        .map(|p| p.id().to_string())
        .collect();
    // A message that STARTS with an @name is for exactly those names: the
    // sender takes them into the chat, and an AI outside that list stays silent
    // even when it spoke last. A name the chat does not hold is still an
    // address, never a fall-through to the last speaker.
    let addressed = if !leads_with_mention(&newest.text) {
        // No leading mention: the message belongs to whoever spoke last, and
        // nobody else. "Last" is the latest conversational text by someone ELSE
        // (you cannot address yourself). An AI's own message never addresses
        // implicitly, or two AIs would answer each other forever; the chain
        // guard below only bounds the explicit ai-to-ai case.
        if is_ai(newest.author.id()) {
            return TurnDecision::Silent;
        }
        // `newest` is the chat's last message on the run_turns path;
        // walk the history BEFORE it.
        chat.messages
            .iter()
            .rev()
            .skip_while(|m| {
                if newest.id.is_empty() {
                    m.at == newest.at && m.author.id() == newest.author.id()
                } else {
                    m.id == newest.id
                }
            })
            .filter(|m| m.kind == MessageKind::Text && m.author.id() != newest.author.id())
            .map(|m| m.author.id().to_string())
            .next()
            .is_some_and(|id| id == ai_member)
    } else {
        leading_mentions(&newest.text, &participant_ids)
            .iter()
            .any(|m| m.as_str() == ai_member)
    };
    if !addressed {
        return TurnDecision::Silent;
    }
    // Humans reset the chain; an AI addressing an AI is bounded.
    if !is_ai(newest.author.id()) {
        return TurnDecision::Respond;
    }
    let turns_since_human = chat
        .messages
        .iter()
        .rev()
        .take_while(|m| is_ai(m.author.id()) || m.kind == MessageKind::Notice)
        .filter(|m| m.kind == MessageKind::Text && m.author.id() == ai_member)
        .count();
    if turns_since_human >= MAX_AI_TURNS_SINCE_HUMAN {
        TurnDecision::NeedsModeration
    } else {
        TurnDecision::Respond
    }
}
/// Take the members a message opens with into the chat: a leading @name makes
/// that project member a participant (human or AI), so they can read the chat
/// and find the line among their mentions. An @name inside the sentence takes
/// nobody along; a chat for everyone already holds them. Returns who joined.
pub fn take_along(chat: &mut Chat, text: &str, members: &[String]) -> Vec<String> {
    if chat.participants.is_empty() {
        return Vec::new();
    }
    let mut joined = Vec::new();
    for id in leading_mentions(text, members) {
        if !chat.participants.iter().any(|p| p.id() == id.as_str()) {
            chat.participants
                .push(joy_model::MemberRef::new(id.clone()));
            joined.push(id.clone());
        }
    }
    joined
}

/// A notice is posted once, not per round: the same text within the last
/// four messages counts as already said.
pub fn recently_noticed(chat: &Chat, text: &str) -> bool {
    chat.messages
        .iter()
        .rev()
        .take(4)
        .any(|m| m.kind == MessageKind::Notice && m.text == text)
}

/// Whether the moderation notice is already the newest notice (post once).
pub fn moderation_already_posted(chat: &Chat) -> bool {
    chat.messages
        .iter()
        .rev()
        .take_while(|m| is_ai(m.author.id()) || m.kind == MessageKind::Notice)
        .any(|m| m.kind == MessageKind::Notice && m.text == MODERATION_NOTICE)
}

/// The closing line of every prompt: the LAST thing a model reads weighs most,
/// and the small vibe models read a change request as a question unless the
/// instruction to act stands right behind the request itself.
const CLOSING: &str = "--- end ---\n\
Your turn. If the last request asks to create, split, assign or change\n\
items, run the joy commands NOW with your shell tool (`joy add ...`,\n\
`joy edit ...`), then reply with what you did and the ids. Reply with your\n\
next chat message only.\n";

const NEW_MESSAGES: &str = "--- new messages ---\n";

/// One message of a chat as an agent reads it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PromptLine {
    /// The message id, never empty.
    pub id: String,
    pub text: String,
}

/// The prompt for one agent turn, its messages one by one.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PromptLines {
    pub head: String,
    pub lines: Vec<PromptLine>,
    pub closing: String,
}

impl PromptLines {
    /// The whole chat, for a fresh session.
    pub fn full(&self) -> String {
        self.join(&self.head, |_| true)
    }

    /// The messages a live session does not know yet.
    pub fn without(&self, known: &BTreeSet<String>) -> String {
        self.join(NEW_MESSAGES, |line| !known.contains(&line.id))
    }

    fn join(&self, head: &str, keep: impl Fn(&PromptLine) -> bool) -> String {
        let mut prompt = head.to_string();
        for line in self.lines.iter().filter(|line| keep(line)) {
            prompt.push_str(&line.text);
            prompt.push('\n');
        }
        prompt.push_str(&self.closing);
        prompt
    }
}

/// `message` as an agent reads it. None for a running-turn marker: nobody said
/// it.
fn prompt_line(message: &ChatMessage) -> Option<PromptLine> {
    let text = match message.kind {
        MessageKind::Turn => return None,
        MessageKind::Notice => format!("[notice] {}", message.text),
        _ => format!("{}: {}", message.author.id(), message.text),
    };
    // an old message without an id is named by its time and author
    let id = match message.id.as_str() {
        "" => format!("{} {}", message.at.to_rfc3339(), message.author.id()),
        id => id.to_string(),
    };
    Some(PromptLine { id, text })
}

/// The prompt for one agent turn: the attributed transcript plus the role
/// instruction. The chat itself IS the context: a fresh session with this
/// prompt has everything either AI has said.
pub fn context_prompt(chat: &Chat, ai_member: &str) -> String {
    prompt_lines(chat, ai_member).full()
}

/// [`context_prompt`] with its messages one by one.
pub fn prompt_lines(chat: &Chat, ai_member: &str) -> PromptLines {
    let title = chat.title.as_deref().unwrap_or("Team chat");
    // The roster is rebuilt every turn from the chat's live participants (the
    // host resolves team/General to the full project membership first), so
    // members added over time appear automatically.
    let roster: Vec<String> = chat
        .participants
        .iter()
        .map(|p| format!("@{}", p.id()))
        .collect();
    let mut prompt = format!("You are {ai_member}, a member of the chat \"{title}\".\n");
    if !roster.is_empty() {
        prompt.push_str(&format!(
            "Members you can reach here by @name: {}.\n",
            roster.join(", ")
        ));
    }
    prompt.push_str(
        "To bring anyone in, @mention them in your reply: that is the only way\n\
         to reach a participant, there is no direct call. Reply with your next\n\
         chat message only, no preamble and no markdown headings. A human\n\
         moderates the room.\n\n",
    );
    // Both vibe models otherwise print the command as text instead of running
    // it (their built-in system prompt nudges them to "give the user the
    // command"): make execution explicit, and pin the joy operating rules.
    prompt.push_str(
        "You have a shell in this project's checkout, and this project is managed\n\
         with Joy. The operating guide is `joy ai tutorial`; its rules apply to you\n\
         here. When a message needs item data or a change, RUN the joy CLI yourself\n\
         with your shell tool (for example `joy show <id>` or `joy ls`) and report\n\
         the result. Never print a command as text for the human to run: if you\n\
         decide to run something, actually run it. Item state changes only through\n\
         the joy CLI, never by editing files under .joy/. Run joy as ONE bare\n\
         command (`joy ls --tree`, `joy show <id> --json`): a bare joy command is\n\
         always allowed, while a piped, redirected or chained line (`| head`,\n\
         `2>&1`, `&&`) counts as an arbitrary shell command and is refused below\n\
         the autonomous level. A request to create, split, assign or change\n\
         items is a request to DO it with the joy CLI (`joy add`, `joy edit`)\n\
         and then report what you did, never to describe what could be done.\n\n\
         --- conversation ---\n",
    );
    PromptLines {
        head: prompt,
        lines: chat.messages.iter().filter_map(prompt_line).collect(),
        closing: CLOSING.to_string(),
    }
}

/// The DELTA prompt for a LIVE session: only what happened since the member's
/// own last message; the session already carries everything before it. None
/// when the member has not spoken yet (the caller replays the full transcript
/// into a fresh session instead).
pub fn delta_prompt(chat: &Chat, ai_member: &str) -> Option<String> {
    // The member's last own LINE. Its own running-turn marker is not one: the
    // client writes the marker after the human's line, and counting it here
    // would hand the agent an empty delta.
    let last_own = chat
        .messages
        .iter()
        .rposition(|m| m.author.id() == ai_member && m.kind != MessageKind::Turn)?;
    let new = PromptLines {
        head: NEW_MESSAGES.to_string(),
        lines: chat.messages[last_own + 1..]
            .iter()
            .filter_map(prompt_line)
            .collect(),
        closing: CLOSING.to_string(),
    };
    Some(new.full())
}

/// Strip tool-call blobs a model may emit as chat text: an identifier run glued
/// directly to a JSON object (`write_file…{"file_path": …}`), the shape of an
/// ACP tool call printed as an answer. Text with an object after whitespace
/// stays. `None` when nothing readable remains. Lives here because every host
/// runs turns.
pub fn sanitize_reply(reply: &str) -> Option<String> {
    let chars: Vec<char> = reply.chars().collect();
    let mut kept = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' && i + 1 < chars.len() && chars[i + 1] == '"' {
            // the identifier run glued to the brace (no whitespace between)
            let glued_len = kept
                .chars()
                .rev()
                .take_while(|c| !c.is_whitespace())
                .count();
            let glued: String = {
                let all: Vec<char> = kept.chars().collect();
                all[all.len() - glued_len..].iter().collect()
            };
            let looks_like_call = !glued.is_empty()
                && glued
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
            if looks_like_call {
                // drop the glued identifier and the whole JSON object
                // (brace-matched, string-aware; a truncated blob eats the
                // rest of the reply)
                for _ in 0..glued_len {
                    kept.pop();
                }
                let mut depth = 0usize;
                let mut in_string = false;
                let mut escaped = false;
                let mut end = chars.len();
                for (offset, &c) in chars[i..].iter().enumerate() {
                    if in_string {
                        if escaped {
                            escaped = false;
                        } else if c == '\\' {
                            escaped = true;
                        } else if c == '"' {
                            in_string = false;
                        }
                        continue;
                    }
                    match c {
                        '"' => in_string = true,
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = i + offset + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                i = end;
                continue;
            }
        }
        kept.push(chars[i]);
        i += 1;
    }
    let cleaned = kept.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_replies_pass_untouched() {
        assert_eq!(
            sanitize_reply("mistral-medium-3.5, at your service."),
            Some("mistral-medium-3.5, at your service.".into())
        );
    }

    #[test]
    fn a_pure_tool_call_blob_is_withheld() {
        // identifier + garbled run glued to JSON args
        let leak = r##"write_fileাব্দ{"file_path": "/Users/x/plan.md", "content": "# Plan\n"}"##;
        assert_eq!(sanitize_reply(leak), None);
    }

    #[test]
    fn a_blob_inside_prose_is_stripped_and_the_prose_stays() {
        let mixed =
            r#"Here is my answer. write_file{"file_path": "x", "content": "{nested} \"q\""} Done."#;
        assert_eq!(
            sanitize_reply(mixed),
            Some("Here is my answer.  Done.".into())
        );
    }

    #[test]
    fn json_after_whitespace_is_legitimate_content() {
        let reply = r#"The config is {"retries": 3} as discussed."#;
        assert_eq!(sanitize_reply(reply), Some(reply.into()));
    }

    #[test]
    fn a_truncated_blob_eats_to_the_end_not_beyond() {
        let cut = r#"call_tool{"arg": "unclosed"#;
        assert_eq!(sanitize_reply(cut), None);
        let with_prefix = format!("Take this. {cut}");
        assert_eq!(sanitize_reply(&with_prefix), Some("Take this.".into()));
    }

    use chrono::{TimeZone, Utc};
    use joy_model::MemberRef;

    fn chat_with(messages: Vec<(&str, &str, MessageKind)>) -> Chat {
        let now = Utc.with_ymd_and_hms(2026, 7, 4, 12, 0, 0).unwrap();
        let mut chat = Chat::new(
            "t1",
            vec![
                MemberRef::new("horst@example.com"),
                MemberRef::new("claude"),
                MemberRef::new("vibe"),
            ],
            now,
        );
        chat.messages = messages
            .into_iter()
            .map(|(author, text, kind)| ChatMessage {
                id: uuid::Uuid::now_v7().to_string(),
                delegated_by: None,
                turn_ms: None,
                tool_steps: None,
                tool: None,
                payload: None,
                details: None,
                attempt: 0,
                reason: None,
                parts: Vec::new(),
                at: now,
                author: MemberRef::new(author),
                text: text.into(),
                kind,
            })
            .collect();
        chat
    }

    /// A 1:1 with vibe, vibe answered, then a line to a person who is not in
    /// the chat.
    fn one_to_one_after_vibe_answered(line: &str) -> (Chat, ChatMessage) {
        let mut chat = chat_with(vec![
            (
                "horst@example.com",
                "@vibe alles im lot?",
                MessageKind::Text,
            ),
            ("vibe", "Nicht alles im Lot.", MessageKind::Text),
            ("horst@example.com", line, MessageKind::Text),
        ]);
        chat.participants = vec![MemberRef::new("horst@example.com"), MemberRef::new("vibe")];
        let newest = chat.messages.last().cloned().unwrap();
        (chat, newest)
    }

    #[test]
    fn a_leading_name_outside_the_chat_is_still_an_address_and_the_last_speaker_stays_silent() {
        let (chat, newest) = one_to_one_after_vibe_answered("@alex@werklust.com bist du da?");
        assert_eq!(decide(&chat, &newest, "vibe"), TurnDecision::Silent);
    }

    #[test]
    fn a_leading_name_of_someone_who_joined_addresses_only_them() {
        let (mut chat, newest) = one_to_one_after_vibe_answered("@alex@werklust.com bist du da?");
        chat.participants.push(MemberRef::new("alex@werklust.com"));
        assert_eq!(decide(&chat, &newest, "vibe"), TurnDecision::Silent);
    }

    #[test]
    fn a_name_inside_the_sentence_is_a_reference_and_the_last_speaker_answers() {
        let (chat, newest) =
            one_to_one_after_vibe_answered("hast du @alex@werklust.com schon gefragt?");
        assert_eq!(decide(&chat, &newest, "vibe"), TurnDecision::Respond);
    }

    #[test]
    fn a_leading_name_takes_the_member_along_and_a_name_inside_the_sentence_does_not() {
        let members = vec![
            "horst@example.com".to_string(),
            "alex@werklust.com".to_string(),
            "vibe".to_string(),
        ];
        let (mut chat, _) = one_to_one_after_vibe_answered("");
        assert!(take_along(&mut chat, "hast du @alex@werklust.com gefragt?", &members).is_empty());
        assert_eq!(
            take_along(&mut chat, "@alex@werklust.com bist du da?", &members),
            vec!["alex@werklust.com".to_string()]
        );
        assert!(chat
            .participants
            .iter()
            .any(|p| p.id() == "alex@werklust.com"));
        assert!(take_along(&mut chat, "@alex@werklust.com noch da?", &members).is_empty());
        let mut everyone = chat_with(Vec::new());
        everyone.participants.clear();
        assert!(take_along(&mut everyone, "@alex@werklust.com hi", &members).is_empty());
        assert!(everyone.participants.is_empty());
    }

    #[test]
    fn mentions_match_a_name_and_an_address() {
        let candidates = vec!["claude".to_string(), "geordi@example.org".to_string()];
        let found = mentions("@claude please ask @geordi@example.org.", &candidates);
        assert_eq!(found.len(), 2);
        assert!(mentions("no at all", &candidates).is_empty());
        assert!(mentions("mail me claude@example.org", &candidates).is_empty());
    }

    #[test]
    fn a_slash_command_never_triggers_a_turn() {
        // A slash line talks to a TOOL: silent even in a solo chat, even right
        // after the AI's reply, and even with an @ref as a command ARGUMENT.
        let mut solo = chat_with(vec![(
            "horst@example.com",
            "/joy ls --tree",
            MessageKind::Text,
        )]);
        solo.participants = vec![MemberRef::new("horst@example.com"), MemberRef::new("vibe")];
        let newest = solo.messages.last().unwrap().clone();
        assert_eq!(decide(&solo, &newest, "vibe"), TurnDecision::Silent);

        let follow = chat_with(vec![
            ("horst@example.com", "@vibe which model?", MessageKind::Text),
            ("vibe", "mistral-medium-3.5.", MessageKind::Text),
            ("horst@example.com", "/joy ls", MessageKind::Text),
        ]);
        let newest = follow.messages.last().unwrap().clone();
        assert_eq!(decide(&follow, &newest, "vibe"), TurnDecision::Silent);

        let arg = chat_with(vec![(
            "horst@example.com",
            "/joy edit VC-0001 -A @vibe",
            MessageKind::Text,
        )]);
        let newest = arg.messages.last().unwrap().clone();
        assert_eq!(decide(&arg, &newest, "vibe"), TurnDecision::Silent);
    }

    #[test]
    fn only_conversational_text_can_address_an_ai() {
        // A tool's persisted RESULT (kind=Tool, authored by the human who ran
        // the command) and a persisted error are never an address.
        for kind in [MessageKind::Tool, MessageKind::Error] {
            let mut solo = chat_with(vec![("horst@example.com", "[tree result]", kind)]);
            solo.participants = vec![MemberRef::new("horst@example.com"), MemberRef::new("vibe")];
            let newest = solo.messages.last().unwrap().clone();
            assert_eq!(
                decide(&solo, &newest, "vibe"),
                TurnDecision::Silent,
                "{kind:?} must not trigger a turn"
            );
        }
    }

    /// A running-turn marker is the AI's own, non-text line: it triggers
    /// nothing, it is not the member's last own line for the delta, and it
    /// never enters a prompt.
    #[test]
    fn a_running_turn_marker_is_silent_and_invisible_to_prompts() {
        let chat = chat_with(vec![
            ("horst@example.com", "@vibe which model?", MessageKind::Text),
            ("vibe", "mistral-medium-3.5.", MessageKind::Text),
            ("horst@example.com", "and the version?", MessageKind::Text),
            ("vibe", "", MessageKind::Turn),
        ]);
        let newest = chat.messages.last().unwrap().clone();
        assert_eq!(decide(&chat, &newest, "vibe"), TurnDecision::Silent);
        // the delta counts from the reply, not from the marker written
        // after the human's line: the agent must see that line
        let delta = delta_prompt(&chat, "vibe").expect("the member spoke before");
        assert!(delta.contains("and the version?"), "{delta}");
        assert!(!delta.contains("vibe: \n"), "{delta}");
    }

    #[test]
    fn the_lines_of_a_prompt_are_the_messages_of_the_chat() {
        let mut chat = chat_with(vec![
            ("horst@example.com", "@vibe which model?", MessageKind::Text),
            ("vibe", "mistral-medium-3.5.", MessageKind::Text),
            ("joy", "the AIs paused", MessageKind::Notice),
            ("vibe", "", MessageKind::Turn),
        ]);
        for (at, message) in chat.messages.iter_mut().enumerate() {
            message.id = format!("m{at}");
        }
        let prompt = prompt_lines(&chat, "vibe");
        let lines: Vec<(&str, &str)> = prompt
            .lines
            .iter()
            .map(|line| (line.id.as_str(), line.text.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                ("m0", "horst@example.com: @vibe which model?"),
                ("m1", "vibe: mistral-medium-3.5."),
                ("m2", "[notice] the AIs paused"),
            ]
        );
        assert!(prompt.head.ends_with("--- conversation ---\n"));
        assert_eq!(prompt.full(), context_prompt(&chat, "vibe"));
        assert_eq!(
            prompt.without(&BTreeSet::from(["m0".to_string(), "m1".to_string()])),
            format!("--- new messages ---\n[notice] the AIs paused\n{CLOSING}")
        );
        let wire = serde_json::to_string(&prompt).unwrap();
        assert_eq!(serde_json::from_str::<PromptLines>(&wire).unwrap(), prompt);
    }

    #[test]
    fn a_session_is_told_what_was_said_to_somebody_else_meanwhile() {
        let mut chat = chat_with(vec![
            ("horst@example.com", "@vibe first", MessageKind::Text),
            ("vibe", "answer one", MessageKind::Text),
            ("geordi@example.org", "@vibe second", MessageKind::Text),
            ("vibe", "answer two", MessageKind::Text),
            ("horst@example.com", "@vibe third", MessageKind::Text),
        ]);
        for (at, message) in chat.messages.iter_mut().enumerate() {
            message.id = format!("m{at}");
        }
        let known = BTreeSet::from(["m0".to_string(), "m1".to_string()]);
        assert_eq!(
            prompt_lines(&chat, "vibe").without(&known),
            format!(
                "{NEW_MESSAGES}geordi@example.org: @vibe second\nvibe: answer two\n\
                 horst@example.com: @vibe third\n{CLOSING}"
            )
        );
    }

    #[test]
    fn messages_without_an_id_stay_apart() {
        let mut chat = chat_with(vec![
            ("horst@example.com", "one", MessageKind::Text),
            ("geordi@example.org", "two", MessageKind::Text),
            ("horst@example.com", "three", MessageKind::Text),
        ]);
        for (at, message) in chat.messages.iter_mut().enumerate() {
            message.id = String::new();
            message.at += chrono::Duration::seconds(at as i64 / 2);
        }
        let ids: BTreeSet<String> = prompt_lines(&chat, "vibe")
            .lines
            .into_iter()
            .map(|line| line.id)
            .collect();
        assert_eq!(ids.len(), 3);
        assert!(!ids.contains(""));
    }

    #[test]
    fn a_follow_up_after_the_ais_reply_needs_no_mention() {
        let chat = chat_with(vec![
            ("horst@example.com", "@vibe which model?", MessageKind::Text),
            ("vibe", "mistral-medium-3.5.", MessageKind::Text),
            (
                "horst@example.com",
                "write that into README.md?",
                MessageKind::Text,
            ),
        ]);
        let newest = chat.messages.last().unwrap();
        assert_eq!(decide(&chat, newest, "vibe"), TurnDecision::Respond);
        // the OTHER AI stays silent: the human is answering vibe
        assert_eq!(decide(&chat, newest, "claude"), TurnDecision::Silent);
    }

    #[test]
    fn consecutive_human_messages_keep_the_exchange_alive() {
        let chat = chat_with(vec![
            ("horst@example.com", "@vibe which model?", MessageKind::Text),
            ("vibe", "mistral-medium-3.5.", MessageKind::Text),
            ("horst@example.com", "ok", MessageKind::Text),
            (
                "horst@example.com",
                "and into README.md please",
                MessageKind::Text,
            ),
        ]);
        let newest = chat.messages.last().unwrap();
        assert_eq!(decide(&chat, newest, "vibe"), TurnDecision::Respond);
    }

    #[test]
    fn another_voice_breaks_the_unmentioned_chain() {
        let chat = chat_with(vec![
            ("horst@example.com", "@vibe which model?", MessageKind::Text),
            ("vibe", "mistral-medium-3.5.", MessageKind::Text),
            ("geordi@example.org", "interesting!", MessageKind::Text),
            (
                "horst@example.com",
                "write it into README.md?",
                MessageKind::Text,
            ),
        ]);
        let newest = chat.messages.last().unwrap();
        assert_eq!(decide(&chat, newest, "vibe"), TurnDecision::Silent);
        assert_eq!(decide(&chat, newest, "claude"), TurnDecision::Silent);
    }

    #[test]
    fn the_first_message_of_a_chat_needs_a_mention_even_in_a_1_to_1() {
        // One rule for every chat size. Nobody spoke before, so nobody is
        // addressed, and the @name that starts the conversation is also what
        // pulls the AI into the room (`add_mentioned_ais`).
        let now = Utc.with_ymd_and_hms(2026, 7, 4, 12, 0, 0).unwrap();
        let mut chat = Chat::new(
            "solo",
            vec![MemberRef::new("horst@example.com"), MemberRef::new("vibe")],
            now,
        );
        fn line(chat: &mut Chat, now: chrono::DateTime<Utc>, text: &str) {
            chat.messages.push(ChatMessage {
                id: format!("m{}", chat.messages.len() + 1),
                at: now,
                author: MemberRef::new("horst@example.com"),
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
            });
        }
        line(&mut chat, now, "which model do you use?");
        let newest = chat.messages.last().unwrap().clone();
        assert_eq!(decide(&chat, &newest, "vibe"), TurnDecision::Silent);

        line(&mut chat, now, "@vibe which model do you use?");
        let newest = chat.messages.last().unwrap().clone();
        assert_eq!(decide(&chat, &newest, "vibe"), TurnDecision::Respond);
    }

    #[test]
    fn a_leading_mention_of_someone_else_silences_the_last_speaker() {
        let chat = chat_with(vec![
            ("horst@example.com", "@vibe which model?", MessageKind::Text),
            ("vibe", "mistral-medium-3.5.", MessageKind::Text),
            (
                "horst@example.com",
                "@claude what do you think?",
                MessageKind::Text,
            ),
        ]);
        let newest = chat.messages.last().unwrap();
        assert_eq!(decide(&chat, newest, "vibe"), TurnDecision::Silent);
        assert_eq!(decide(&chat, newest, "claude"), TurnDecision::Respond);
    }

    #[test]
    fn a_mention_in_mid_sentence_refers_and_does_not_address() {
        // Position, not spelling: "I already asked @claude" is about claude, it
        // is not a question TO claude. It continues the exchange with whoever
        // spoke last.
        let chat = chat_with(vec![
            ("horst@example.com", "@vibe which model?", MessageKind::Text),
            ("vibe", "mistral-medium-3.5.", MessageKind::Text),
            (
                "horst@example.com",
                "thanks, I already asked @claude about that",
                MessageKind::Text,
            ),
        ]);
        let newest = chat.messages.last().unwrap();
        assert_eq!(decide(&chat, newest, "claude"), TurnDecision::Silent);
        assert_eq!(decide(&chat, newest, "vibe"), TurnDecision::Respond);
    }

    #[test]
    fn only_mentioned_ai_responds() {
        let chat = chat_with(vec![(
            "horst@example.com",
            "@claude check this",
            MessageKind::Text,
        )]);
        let newest = chat.messages.last().unwrap();
        assert_eq!(decide(&chat, newest, "claude"), TurnDecision::Respond);
        assert_eq!(decide(&chat, newest, "vibe"), TurnDecision::Silent);
    }

    #[test]
    fn context_prompt_lists_the_live_roster_and_the_mention_only_rule() {
        let chat = chat_with(vec![(
            "horst@example.com",
            "@vibe which model?",
            MessageKind::Text,
        )]);
        let prompt = context_prompt(&chat, "vibe");
        // roster is built from the live participants: AIs by short alias,
        // humans by their id, so members added over time appear on their own
        assert!(prompt.contains("@horst@example.com"));
        assert!(prompt.contains("@claude"));
        assert!(prompt.contains("@vibe"));
        assert!(prompt.contains("the only way"));
        assert!(prompt.contains("no direct call"));
    }

    #[test]
    fn ai_chain_is_bounded_and_human_resets() {
        // claude asked vibe, vibe answered, claude reacted, vibe answered: each
        // has 2 turns since the human, so the next AI address must moderate; a
        // human message resets.
        let chat = chat_with(vec![
            (
                "horst@example.com",
                "@claude kick it off",
                MessageKind::Text,
            ),
            ("claude", "@vibe what is the state?", MessageKind::Text),
            ("vibe", "@claude two tests fail", MessageKind::Text),
            ("claude", "@vibe which ones?", MessageKind::Text),
            ("vibe", "@claude the auth pair", MessageKind::Text),
        ]);
        let newest = chat.messages.last().unwrap();
        assert_eq!(
            decide(&chat, newest, "claude"),
            TurnDecision::NeedsModeration
        );
        // vibe addressed by claude at this point would also be over budget
        let chat2 = chat_with(vec![
            ("horst@example.com", "@claude go", MessageKind::Text),
            ("claude", "@vibe q1", MessageKind::Text),
            ("vibe", "@claude a1", MessageKind::Text),
            ("claude", "@vibe q2", MessageKind::Text),
        ]);
        let newest2 = chat2.messages.last().unwrap();
        assert_eq!(decide(&chat2, newest2, "vibe"), TurnDecision::Respond);
        let chat3 = chat_with(vec![
            ("claude", "@vibe q", MessageKind::Text),
            ("vibe", "@claude a", MessageKind::Text),
            ("horst@example.com", "@claude summarize", MessageKind::Text),
        ]);
        let newest3 = chat3.messages.last().unwrap();
        assert_eq!(decide(&chat3, newest3, "claude"), TurnDecision::Respond);
    }

    #[test]
    fn unknown_mentions_surface_and_known_ones_do_not() {
        let candidates = vec!["claude".to_string(), "horst@example.com".to_string()];
        assert!(unknown_mentions("@claude please check", &candidates).is_empty());
        assert!(unknown_mentions("cc @horst@example.com", &candidates).is_empty());
        assert_eq!(
            unknown_mentions("@nobody take a look", &candidates),
            vec!["nobody".to_string()]
        );
        // punctuation-cleaned, several at once, dupes preserved in order
        assert_eq!(
            unknown_mentions("@ghost: hi, @claude and @phantom.", &candidates),
            vec!["ghost".to_string(), "phantom".to_string()]
        );
        assert!(unknown_mentions("meet @ 5pm", &candidates).is_empty());
    }

    #[test]
    fn moderation_notice_posts_once() {
        let mut chat = chat_with(vec![("claude", "@vibe q", MessageKind::Text)]);
        assert!(!moderation_already_posted(&chat));
        chat.messages.push(ChatMessage {
            id: uuid::Uuid::now_v7().to_string(),
            delegated_by: None,
            turn_ms: None,
            tool_steps: None,
            tool: None,
            payload: None,
            details: None,
            attempt: 0,
            reason: None,
            parts: Vec::new(),
            at: chat.updated,
            author: MemberRef::new("claude"),
            text: MODERATION_NOTICE.into(),
            kind: MessageKind::Notice,
        });
        assert!(moderation_already_posted(&chat));
    }

    #[test]
    fn context_prompt_carries_the_whole_transcript() {
        let chat = chat_with(vec![
            ("horst@example.com", "hello", MessageKind::Text),
            ("vibe", "hi @claude", MessageKind::Text),
        ]);
        let prompt = context_prompt(&chat, "claude");
        assert!(prompt.contains("You are claude"));
        assert!(prompt.contains("horst@example.com: hello"));
        assert!(prompt.contains("vibe: hi @claude"));
    }

    #[test]
    fn the_delta_prompt_carries_only_whats_new_to_the_member() {
        let chat = chat_with(vec![
            ("horst@example.com", "hi claude", MessageKind::Text),
            ("claude", "hello!", MessageKind::Text),
            ("horst@example.com", "and now?", MessageKind::Text),
            ("vibe", "vibe here", MessageKind::Text),
        ]);
        let delta = delta_prompt(&chat, "claude").expect("spoke before");
        assert!(delta.contains("and now?"));
        assert!(delta.contains("vibe here"));
        assert!(!delta.contains("hi claude"), "already in the session");
        assert!(!delta.contains("hello!"), "own message never repeats");
        let chat2 = chat_with(vec![("horst@example.com", "hi", MessageKind::Text)]);
        assert!(delta_prompt(&chat2, "claude").is_none());
    }
}
