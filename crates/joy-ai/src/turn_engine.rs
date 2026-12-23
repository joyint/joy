// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! THE chat turn core (JI-0179-4F, JOY-0249-D2): one codebase for every
//! host.
//!
//! The turn LOOP lives in the sealed chat client (sealedChatProvider),
//! shared by the web and the desktop app, because only the key holder
//! can read the conversation (operator decision 2026-07-28). What a host
//! contributes is exactly ONE turn: run the agent, stream its live
//! activity, and return the outcome. Until 2026-08 each host had its own
//! copy of that too — its own level fallback, its own outcome assembly,
//! its own activity field mapping — and every fix that landed in one
//! copy silently made the other one poorer.
//!
//! The rule: hosts never decide anything product-shaped. This module
//! owns the per-turn choreography ([`run_host_turn`]), the live-activity
//! wire shape ([`WireActivity`]), the delivery contract ([`TurnSink`]:
//! everything a turn streamed is DELIVERED before its result returns,
//! so a stray trailing chunk can never overtake the reply), the level
//! resolution, the execution record and every sentence a person reads.
//! A host implements only the last mile: publish one [`WireActivity`]
//! on its transport, and run one agent.
//!
//! The waiting state of a turn is NOT on this wire (JAPP-0268-E8,
//! JP-0134-48): the client that drives the turn persists a `turn`
//! message under the id its reply will carry and replaces it with the
//! outcome, so every participant sees the running turn from the chat
//! itself. Hosts stream only what the agent produced meanwhile, and the
//! questions the lane puts to the person the turn runs for (JOY-028A-DC).

use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use joy_chat::model::AgentMode;
use joy_core::member_ref::MemberRef;
use joy_core::model::config::InteractionLevel;

/// Live activity of a RUNNING turn (JI-0172-EE): the agent's streamed
/// chunks, thoughts and tool calls, and the questions the lane puts to
/// the person the turn runs for (JOY-028A-DC). One vocabulary for every
/// transport; ephemeral: it fills the persisted running-turn row while
/// the turn runs, and the persisted outcome is the only truth.
#[derive(Debug, Clone)]
pub enum TurnActivity {
    /// A piece of the reply text.
    Chunk { text: String },
    /// A piece of the reasoning text.
    Thought { text: String },
    /// A tool call started or changed status.
    Tool {
        id: String,
        title: String,
        status: String,
    },
    /// A non-text content block arrived (JOY-024B-AC interim): the fact
    /// and its shape, never the payload — visible instead of dropped
    /// until content v2 carries the media itself.
    Content { kind: String, label: String },
    /// The turn's plan, whole, as Markdown: every event REPLACES the
    /// last (a protocol plan update carries the full list; the tool's
    /// own plan arrives once at the end). One shape for every tool
    /// (`crate::adapter_behaviour`).
    Plan { text: String },
    /// The lane asks the present person about a tool call the policy
    /// does not grant, and again once the question is settled
    /// (`crate::acp_lane::TurnGate`). Never produced from an agent
    /// notification.
    Gate(GateQuestion),
}

/// One question a running turn puts to its present person (JOY-028A-DC).
#[derive(Debug, Clone, PartialEq)]
pub struct GateQuestion {
    /// The lane's id of the question, unique per turn gate registry; the
    /// person's answer names it.
    pub id: u32,
    /// The tool call the question opens (ACP tool_call_id): a settled
    /// answer sits on that call's row, the same rule as
    /// `crate::acp_lane::Collected::record_permission`.
    pub call: String,
    /// What the agent wants to do, as the person reads it.
    pub title: String,
    /// The choices the agent offered, in its order.
    pub options: Vec<GateOption>,
    /// None while the question is open; the answer word once settled
    /// ("allowed (person)", "denied (person)", "denied (no answer)").
    pub answered: Option<&'static str>,
}

/// One choice the agent offered for a question.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct GateOption {
    /// The agent's option id, sent back verbatim when the person picks it.
    pub id: String,
    /// The agent's label for it.
    pub name: String,
    /// The ACP option kind as its wire word: "allow_once" |
    /// "allow_always" | "reject_once" | "reject_always".
    pub kind: String,
}

impl TurnActivity {
    /// The wire kind, identical on the bus and the Tauri event, so the
    /// channel needs exactly one switch.
    /// PAIRED with chat-client TURN_ACTIVITY_KINDS (JAPP-01A4-6E): a new
    /// kind lands in both lists in the same change.
    pub fn kind(&self) -> &'static str {
        match self {
            TurnActivity::Chunk { .. } => "turn-chunk",
            TurnActivity::Thought { .. } => "turn-thought",
            TurnActivity::Tool { .. } => "turn-tool",
            TurnActivity::Content { .. } => "turn-content",
            TurnActivity::Plan { .. } => "turn-plan",
            TurnActivity::Gate(_) => "turn-gate",
        }
    }
}

/// The ONE wire shape of a live turn event, on every transport
/// (JOY-0249-D2): the chat bus wraps it in its ChatEvent, the Tauri
/// event carries it directly; the client folds both into the same
/// TurnActivityEvent. Field reuse by design: `text` is the chunk or
/// thought text, the tool title or the content label, `tool` the
/// tool-call id or the content kind, `payload` the tool status. A gate
/// puts its title in `text`, the gate id in `tool` and the JSON
/// `{call, options, answered}` in `payload`.
///
/// Every event names its turn (`turn_id`): the id of the turn's message,
/// the marker the driving client wrote and the reply that replaces it.
/// The bus and the turn's own call are two connections with no order
/// between them, so a client CAN see a turn's last chunk after its reply;
/// with the id it attaches every event to the one turn it belongs to and
/// an event of a settled turn has no place left to go (JAPP-0278-A2).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireActivity {
    /// The message id of the turn this event belongs to.
    pub turn_id: String,
    /// "turn-chunk" | "turn-thought" | "turn-tool" | "turn-content" |
    /// "turn-plan" | "turn-gate" (see [`TurnActivity::kind`])
    pub kind: String,
    pub text: String,
    pub tool: String,
    pub payload: String,
}

impl WireActivity {
    /// One streamed activity event of the turn `turn_id` on the wire.
    pub fn of(turn_id: &str, activity: &TurnActivity) -> Self {
        let (text, tool, payload) = match activity {
            TurnActivity::Chunk { text }
            | TurnActivity::Thought { text }
            | TurnActivity::Plan { text } => (text.clone(), String::new(), String::new()),
            TurnActivity::Tool { id, title, status } => (title.clone(), id.clone(), status.clone()),
            // field reuse: text carries the human label, tool the
            // content kind ("image", "audio", ...)
            TurnActivity::Content { kind, label } => (label.clone(), kind.clone(), String::new()),
            // field reuse: text carries the question's title, tool the
            // gate id the answer names, payload the rest as JSON
            TurnActivity::Gate(question) => (
                question.title.clone(),
                question.id.to_string(),
                serde_json::json!({
                    "call": question.call,
                    "options": question.options,
                    "answered": question.answered,
                })
                .to_string(),
            ),
        };
        WireActivity {
            turn_id: turn_id.into(),
            kind: activity.kind().into(),
            text,
            tool,
            payload,
        }
    }
}

/// How live turn events reach the room. The ONE host-specific part of
/// the streaming path: the platform awaits a chat-bus publish, the
/// desktop wraps its (synchronous) Tauri emit.
///
/// The delivery CONTRACT (JOY-0249-D2): the shared lane awaits every
/// delivery and drains the stream before a turn's result returns, so the
/// host has handed every event over before it answers. A delivery the
/// sink does not finish in time (JOY-02ED-B4: one idle span per event
/// while the prompt runs, one shared span for the whole tail after it,
/// never past the turn's hard limit) ends the sink's part of the turn:
/// it gets no further events, and the turn's record names an end so the
/// person sees that something is missing: one already named (capped,
/// auth-required) stays, otherwise it ends as timed out. Only a delivery
/// during the prompt also cancels the prompt. What the client
/// sees is a different matter: the events travel the bus, the result its
/// own call, and the two are not ordered against each other. That is
/// why every event names its turn (`WireActivity::turn_id`), and the
/// client attaches by that, never by arrival. Implementations swallow
/// their own transport errors — a lost ephemeral event must never fail
/// the turn.
pub trait TurnSink: Send + Sync {
    fn deliver<'a>(
        &'a self,
        activity: WireActivity,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

/// Why an AI member cannot take a turn for this sender. Conditions are
/// host capabilities (a local host knows about installed binaries, the
/// platform knows about keys); the SENTENCES for them live here.
pub enum Usability {
    Usable,
    /// Platform: the sender has no usable API key for this member.
    NoKey,
    /// Platform: the sender has not delegated to this member, so a turn
    /// could not act under their name. The AI never acts under anyone
    /// else's (operator rule, 2026-07-29: no exception).
    NotDelegated,
    /// Desktop: the tool is not installed on this machine.
    NotInstalled {
        hint: String,
    },
    /// Desktop: the tool is not activated in this project.
    NotActivated,
    /// Both hosts: the member names no adapter, or one no host knows.
    AdapterNotSetUp,
}

/// The words a notice of a turn that did not run carries as its reason
/// (`ChatMessage::reason`, JOY-02EE-B7): one kebab-case word per cause,
/// the client's short head is picked by it and the sentence stays the
/// details. Every host sets them from here.
pub mod reason {
    /// The sender has no usable API key for the member.
    pub const NO_KEY: &str = "no-key";
    /// The sender has not delegated to the member.
    pub const NOT_DELEGATED: &str = "not-delegated";
    /// The tool is not installed on this machine.
    pub const NOT_INSTALLED: &str = "not-installed";
    /// The tool is not activated in this project.
    pub const NOT_ACTIVATED: &str = "not-activated";
    /// The member names no adapter, or one no host knows.
    pub const ADAPTER_NOT_SET_UP: &str = "adapter-not-set-up";
    /// The member's monthly budget is spent.
    pub const BUDGET_USED_UP: &str = "budget-used-up";
    /// The member's grants do not allow the turn.
    pub const NOT_ALLOWED: &str = "not-allowed";
    /// The provider rejected the API key the turn ran on.
    pub const KEY_REJECTED: &str = "key-rejected";
}

impl Usability {
    /// Why the member cannot run, as the one kebab-case word the notice
    /// message carries ([`reason`]). None: the member is usable.
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Usability::Usable => None,
            Usability::NoKey => Some(reason::NO_KEY),
            Usability::NotDelegated => Some(reason::NOT_DELEGATED),
            Usability::NotInstalled { .. } => Some(reason::NOT_INSTALLED),
            Usability::NotActivated => Some(reason::NOT_ACTIVATED),
            Usability::AdapterNotSetUp => Some(reason::ADAPTER_NOT_SET_UP),
        }
    }
}

/// One agent turn, as the core requests it from the host's agent
/// plumbing (docker lane on the platform, PATH lane on the desktop).
pub struct TurnRequest<'a> {
    pub member: &'a str,
    /// The message id of the turn (JAPP-0278-A2): the marker the client
    /// wrote, the reply that replaces it, and the name on every streamed
    /// event of this turn.
    pub turn_id: &'a str,
    /// The full transcript prompt; a fresh session replays this.
    pub prompt: String,
    /// The delta since the member's last turn; a live session prefers it
    /// (JP-0085-F4). None when there is nothing new.
    pub prompt_delta: Option<String>,
    /// The one-way derived agent mode for the ACP boundary.
    pub mode: AgentMode,
    /// The effective interaction level the turn runs under.
    pub level: InteractionLevel,
}

/// The platform's money answer for a finished turn: the member's spend
/// after this turn against the cap shown in the info popover. A local
/// host has no budget and returns None from its outcome.
pub struct BudgetSnapshot {
    pub spent_cents: u64,
    pub cap_cents: Option<u64>,
}

/// What one agent turn produced. Hosts fill what they can observe and
/// leave the rest None; the core never invents a value.
#[derive(Default)]
pub struct TurnOutcome {
    pub reply: String,
    /// The activity block (v1 details JSON) if the host collected one.
    pub details: Option<String>,
    pub tool_steps: u32,
    pub cost_cents: Option<u64>,
    pub tokens: Option<u64>,
    /// The model that answered, when the host routed one.
    pub model: Option<String>,
    /// The turn was stopped early by a per-message spend cap.
    pub capped: bool,
    /// How many permission round-trips this turn was REFUSED. An agent
    /// that is not allowed to do what it planned typically ends its turn
    /// without a word (measured with vibe-acp 2.22, JAPP-0152-81).
    pub denied: u32,
    pub budget: Option<BudgetSnapshot>,
}

/// The pre-turn capability check, before the host spends anything: a
/// refusal here costs nothing (the platform refuses before spending,
/// JI-014A).
pub enum Preflight {
    Ready,
    BudgetExhausted,
}

/// Everything ONE host turn starts from. The prompt and the chat-scoped
/// level override come from the client, which alone holds the chat key;
/// the rest is host capability.
pub struct HostTurnSpec<'a> {
    pub root: &'a Path,
    pub member: &'a str,
    /// The message id of the turn, minted by the client that drives it
    /// (JAPP-0268-E8): its marker, its reply and every streamed event of
    /// it carry this one id (JAPP-0278-A2).
    pub turn_id: &'a str,
    pub prompt: String,
    pub prompt_delta: Option<String>,
    /// The level the person chose for this turn (JI-018C-06); only the
    /// client knows it, so it sends it. It never reaches beyond what the
    /// AI member may do for them.
    pub level_override: Option<InteractionLevel>,
    /// The person the turn runs for, by member id: what the AI member
    /// may do is what the project and this person allow it
    /// (JI-019D-46).
    pub delegator: &'a str,
}

/// What the client gets back from one host turn: either the reply with
/// its execution record, or the one human sentence why there is none.
/// Serializes camelCase: it IS the wire shape of the desktop's Tauri
/// answer, and the platform's proto mirrors the same fields.
#[derive(Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostTurnOutcome {
    pub reply: String,
    pub notice: String,
    pub turn_ms: u32,
    pub tool_steps: u32,
    pub details: String,
    /// The model the agent reported, for the host's postmortem line.
    pub model: String,
    /// A refusal before the turn ran: [`Usability::reason`], for the
    /// client to write onto the notice message. Empty otherwise.
    pub reason: String,
}

/// Run ONE host turn: resolve the level, run the agent, assemble the
/// outcome. The choreography both hosts used to copy by hand — level
/// fallback, timing, execution record, error wording — lives here
/// exactly once. `run_agent` is the host's agent plumbing; everything it
/// streams rides the [`TurnSink`] the host handed to its lane, delivered
/// in order and drained before this returns.
pub fn run_host_turn(
    spec: HostTurnSpec,
    run_agent: impl FnOnce(&TurnRequest) -> Result<TurnOutcome, String>,
) -> HostTurnOutcome {
    let alias = spec.member;
    // The level is joy-core's to say, the same on every host: what the
    // person chose, within what the AI member may do for them. A member
    // whose grants do not hold does not run at all.
    let level = match joy_core::auth::grants::turn_level_at(
        spec.root,
        spec.member,
        spec.delegator,
        spec.level_override,
    ) {
        Ok(level) => level,
        Err(why) => {
            return HostTurnOutcome {
                notice: format!("@{alias} did not run: {why}"),
                reason: reason::NOT_ALLOWED.to_string(),
                ..Default::default()
            }
        }
    };
    let request = TurnRequest {
        member: spec.member,
        turn_id: spec.turn_id,
        prompt: spec.prompt,
        prompt_delta: spec.prompt_delta,
        mode: joy_chat::model::agent_mode::from_level(level),
        level,
    };
    let started = std::time::Instant::now();
    // Nothing settles the running-turn row from here: the client that
    // drives the turn replaces its own persisted marker with this outcome
    // (JAPP-0268-E8, JAPP-0169-78). This side being finished is not the
    // room having the answer — the client still has to seal and commit.
    match run_agent(&request) {
        Ok(out) => HostTurnOutcome {
            turn_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
            tool_steps: out.tool_steps,
            // level, model, cost, tokens and the budget snapshot: the
            // execution record the info popover reads (JAPP-016A-E0).
            details: turn_details(&out, level).unwrap_or_default(),
            model: out.model.clone().unwrap_or_default(),
            reply: out.reply,
            ..Default::default()
        },
        // The adapter's raw text is container-prefixed and tag-wrapped;
        // this module owns the wording both hosts show (JP-00A8-C9).
        Err(raw) => {
            let (notice, reason) = humanized(alias, &raw);
            HostTurnOutcome {
                notice,
                reason: reason.unwrap_or_default().to_string(),
                ..Default::default()
            }
        }
    }
}

/// The refusal a host answers with when the member cannot run: the
/// sentence as the notice and the word for it as the reason, set in this
/// one place for both hosts. None: the member is usable.
pub fn usability_refusal(
    alias: &str,
    usability: &Usability,
    sender: &MemberRef,
) -> Option<HostTurnOutcome> {
    Some(HostTurnOutcome {
        notice: usability_notice(alias, usability, sender)?,
        reason: usability.reason()?.to_string(),
        ..Default::default()
    })
}

/// The one sentence per unusable condition. None: the member is usable.
/// `sender` is the person the turn would act for. Every member in it is
/// shown the way joy shows a member ([`MemberRef::display`], through the
/// resolver the host installed), never by its raw ref.
pub fn usability_notice(alias: &str, usability: &Usability, sender: &MemberRef) -> Option<String> {
    let alias = MemberRef::new(alias).display();
    let sender = sender.display();
    match usability {
        Usability::Usable => None,
        // One short line each (Horst 2026-09-30: nobody reads a paragraph
        // in a chat): what is wrong, and where to fix it.
        Usability::NoKey => Some(format!(
            "@{alias} has no API key for {sender}. Settings → AI members."
        )),
        Usability::NotDelegated => Some(format!(
            "@{alias} is not delegated by {sender}. Settings → AI members."
        )),
        Usability::NotInstalled { hint } => {
            Some(format!("@{alias} is not set up on this machine ({hint})."))
        }
        Usability::NotActivated => Some(format!(
            "@{alias} is not activated here. Settings → Local AI."
        )),
        Usability::AdapterNotSetUp => Some(format!(
            "@{alias} has no adapter set up. Settings → AI members."
        )),
    }
}

/// The execution record for ONE finished turn (JI-014A / JI-0162):
/// level, model, cost, tokens and the budget snapshot where a host has
/// one, folded into the details the info popover reads.
pub fn turn_details(out: &TurnOutcome, level: InteractionLevel) -> Option<String> {
    joy_chat_store::turn_meta::augment_details(
        out.details.clone(),
        &joy_chat_store::turn_meta::TurnMeta {
            model: out.model.as_deref(),
            cost_cents: out.cost_cents,
            tokens: out.tokens,
            interaction_level: Some(&level.to_string()),
            spent_cents: out.budget.as_ref().map(|b| b.spent_cents),
            cap_cents: out.budget.as_ref().and_then(|b| b.cap_cents),
        },
    )
}

/// What the room is told when a member's money is spent.
pub fn budget_notice(alias: &str) -> String {
    format!("@{alias} is over its monthly budget. Settings → AI members.")
}

/// The refusal a host answers with when the member's money is spent: the
/// sentence as the notice, [`reason::BUDGET_USED_UP`] as the reason.
pub fn budget_refusal(alias: &str) -> HostTurnOutcome {
    HostTurnOutcome {
        notice: budget_notice(alias),
        reason: reason::BUDGET_USED_UP.to_string(),
        ..Default::default()
    }
}

/// Turn a raw adapter error into a human chat notice (operator
/// 2026-07-20). The adapter emits container-prefixed, tag-wrapped text
/// like `acp chat turn in joyint-project-…: <vibe_stop_event>Price limit
/// exceeded: $0.07 > $0.05</vibe_stop_event>`; none of that belongs in a
/// chat. A spend/budget stop points at Settings without inventing a
/// figure; anything else becomes a short honest line.
pub fn humanize_turn_error(alias: &str, raw: &str) -> String {
    humanized(alias, raw).0
}

/// [`humanize_turn_error`] with the word for the one cause a notice of a
/// failed run names: [`reason::KEY_REJECTED`] when the provider refused
/// the key, None for everything else.
fn humanized(alias: &str, raw: &str) -> (String, Option<&'static str>) {
    // drop the "…chat turn in <container>: " prefix
    let after = raw
        .find("chat turn in ")
        .and_then(|i| raw[i..].find(": ").map(|j| &raw[i + j + 2..]))
        .unwrap_or(raw);
    // strip any <tag> … </tag> wrappers, then collapse whitespace
    let mut cleaned = String::new();
    let mut in_tag = false;
    for c in after.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => cleaned.push(c),
            _ => {}
        }
    }
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = cleaned.to_lowercase();
    // The provider refused the key: nothing about the turn is wrong and no
    // retry will help, so say what it is and who can fix it (Horst
    // 2026-09-30: five retries on Integrate against an expired Mistral
    // key, each answered "could not finish this turn: acp prompt: API
    // error from mistral … Invalid API key").
    if lower.contains("invalid api key")
        || lower.contains("incorrect api key")
        || lower.contains("api key expired")
        || lower.contains("unauthorized")
        || lower.contains("authentication")
        || lower.contains(" 401")
    {
        let provider = lower
            .find("api error from ")
            .map(|i| {
                lower[i + "api error from ".len()..]
                    .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
                    .next()
                    .unwrap_or("")
                    .to_string()
            })
            .filter(|p| !p.is_empty());
        let sentence = match provider {
            Some(p) => format!(
                "@{alias}: API key for {p} invalid or expired. Renew in Settings → AI members."
            ),
            None => {
                format!("@{alias}: API key invalid or expired. Renew in Settings → AI members.")
            }
        };
        return (sentence, Some(reason::KEY_REJECTED));
    }
    if lower.contains("limit exceeded") || lower.contains("price limit") || lower.contains("budget")
    {
        return (
            format!("@{alias} stopped at its spend limit. Settings → AI members."),
            None,
        );
    }
    let short: String = cleaned.chars().take(120).collect();
    if short.is_empty() {
        (format!("@{alias} could not finish. Try again."), None)
    } else {
        (format!("@{alias} could not finish: {short}"), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A member without an adapter is told so, with where to set one up:
    /// the same sentence on the desktop and the platform.
    #[test]
    fn a_member_without_an_adapter_is_sent_to_the_ai_member_settings() {
        let sender = MemberRef::new("dev@example.com");
        let refusal =
            usability_refusal("claude", &Usability::AdapterNotSetUp, &sender).expect("refused");
        assert_eq!(refusal.reason, reason::ADAPTER_NOT_SET_UP);
        assert_eq!(
            refusal.notice,
            "@claude has no adapter set up. Settings → AI members."
        );
    }

    /// Every condition that refuses a turn carries its word, and a usable
    /// member none: the client's head is chosen by it (JOY-02EE-B7).
    #[test]
    fn each_refusal_carries_its_reason() {
        let sender = MemberRef::new("dev@example.com");
        let cases = [
            (Usability::NoKey, "no-key"),
            (Usability::NotDelegated, "not-delegated"),
            (
                Usability::NotInstalled {
                    hint: "vibe-acp not on PATH".into(),
                },
                "not-installed",
            ),
            (Usability::NotActivated, "not-activated"),
            (Usability::AdapterNotSetUp, "adapter-not-set-up"),
        ];
        for (usability, word) in cases {
            assert_eq!(usability.reason(), Some(word));
            let refusal = usability_refusal("vibe", &usability, &sender).expect("refused");
            assert_eq!(refusal.reason, word);
            // the sentence stays what it was: it becomes the details
            assert_eq!(
                Some(refusal.notice),
                usability_notice("vibe", &usability, &sender)
            );
            assert!(refusal.reply.is_empty());
        }
        assert_eq!(Usability::Usable.reason(), None);
        assert!(usability_refusal("vibe", &Usability::Usable, &sender).is_none());
    }

    /// The person in the sentence is shown the way joy shows a member:
    /// through the installed resolver, never by the raw ref. In an
    /// anonymous project the opaque id resolves to the name.
    #[test]
    fn the_notice_names_the_sender_through_the_resolver() {
        use joy_core::members_file::{MemberInfo, MembersFile};
        let mut members = MembersFile::default();
        members.members.insert(
            "m-7f3a".into(),
            MemberInfo {
                email: "ada@example.com".into(),
                name: Some("Ada".into()),
            },
        );
        joy_core::member_ref::install(joy_core::member_ref::MemberResolver::anonymous(Some(
            members,
        )));
        let notice = usability_notice("vibe", &Usability::NoKey, &MemberRef::new("m-7f3a"));
        joy_core::member_ref::uninstall();
        let notice = notice.expect("refused");
        assert_eq!(
            notice,
            "@vibe has no API key for Ada. Settings → AI members."
        );
        assert!(!notice.contains("m-7f3a"), "{notice}");
    }

    #[test]
    fn a_host_turn_assembles_the_record() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = HostTurnSpec {
            root: dir.path(),
            member: "vibe",
            turn_id: "m-1",
            prompt: "full".into(),
            prompt_delta: Some("delta".into()),
            level_override: Some(InteractionLevel::Autonomous),
            delegator: "dev@example.com",
        };
        let outcome = run_host_turn(spec, |req| {
            // the choreography hands the agent everything resolved, the
            // turn's identity included (JAPP-0278-A2)
            assert_eq!(req.level, InteractionLevel::Autonomous);
            assert_eq!(req.prompt_delta.as_deref(), Some("delta"));
            assert_eq!(req.turn_id, "m-1");
            Ok(TurnOutcome {
                reply: "da".into(),
                tool_steps: 2,
                model: Some("mistral-medium".into()),
                tokens: Some(9),
                ..Default::default()
            })
        });
        assert_eq!(outcome.reply, "da");
        assert_eq!(outcome.tool_steps, 2);
        assert_eq!(outcome.model, "mistral-medium");
        assert!(outcome.notice.is_empty());
        assert!(
            outcome.details.contains("autonomous"),
            "{}",
            outcome.details
        );
        assert!(outcome.details.contains("mistral-medium"));
    }

    #[test]
    fn a_failed_agent_run_becomes_the_one_human_sentence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = HostTurnSpec {
            root: dir.path(),
            member: "vibe",
            turn_id: "m-2",
            prompt: "full".into(),
            prompt_delta: None,
            level_override: None,
            delegator: "dev@example.com",
        };
        let outcome = run_host_turn(spec, |_req| {
            Err("chat turn in joyint-project-x: <err>connection reset by peer</err>".into())
        });
        assert!(outcome.reply.is_empty());
        assert_eq!(
            outcome.notice,
            "@vibe could not finish: connection reset by peer"
        );
        // a failure that is no key rejection names no reason
        assert!(outcome.reason.is_empty(), "{}", outcome.reason);
    }

    /// A key the provider rejects ends the run with the sentence that says
    /// so and the word for it (JOY-02EE-B7).
    #[test]
    fn a_rejected_key_ends_the_run_with_its_reason() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = HostTurnSpec {
            root: dir.path(),
            member: "vibe",
            turn_id: "m-4",
            prompt: "full".into(),
            prompt_delta: None,
            level_override: None,
            delegator: "dev@example.com",
        };
        let raw = "acp prompt: API error from mistral (401): Invalid API key";
        let outcome = run_host_turn(spec, |_req| Err(raw.into()));
        assert_eq!(outcome.notice, humanize_turn_error("vibe", raw));
        assert_eq!(outcome.reason, "key-rejected");
    }

    /// An expired or invalid provider key is not the turn's fault and no
    /// retry helps (Horst 2026-09-30, Integrate): the notice names the
    /// provider and who can fix it, never the raw "acp prompt: API error".
    #[test]
    fn an_invalid_provider_key_is_named_and_points_at_the_administrator() {
        let raw = "acp chat turn in joyint-project-x: acp prompt: API error from mistral \
                   (model: devstral-small-latest): Invalid API key. Please check your API key \
                   and try again.";
        assert_eq!(
            humanize_turn_error("vibe", raw),
            "@vibe: API key for mistral invalid or expired. Renew in Settings → AI members."
        );
        // a bare 401 without a provider name still says what it is
        assert_eq!(
            humanize_turn_error("claude", "HTTP 401 Unauthorized"),
            "@claude: API key invalid or expired. Renew in Settings → AI members."
        );
        // a spend stop is still a spend stop
        assert!(
            humanize_turn_error("vibe", "Price limit exceeded: $0.07 > $0.05")
                .contains("spend limit")
        );
    }

    #[test]
    fn a_member_whose_grants_do_not_hold_does_not_run() {
        use joy_core::auth::vouch::{self, Occasion};
        use joy_core::auth::IdentityKeypair;
        use joy_core::model::project::{Member, MemberCapabilities};

        let dir = tempfile::tempdir().expect("tempdir");
        joy_core::init::init(joy_core::init::InitOptions {
            root: dir.path().to_path_buf(),
            name: Some("Turns".into()),
            acronym: Some("TU".into()),
            user: Some("dev@example.com".into()),
            language: None,
            host: joy_core::host::HostKind::Background,
            ask: None,
        })
        .unwrap();
        let kp = IdentityKeypair::from_seed(&[5; 32]);
        let mut project = joy_core::store::load_project(dir.path()).unwrap();
        project
            .member_by_key_mut("dev@example.com")
            .unwrap()
            .verify_key = Some(kp.public_key().to_hex());
        let mut vibe = Member::ai(MemberCapabilities::Specific(
            [(joy_core::model::item::Capability::Plan, Default::default())].into(),
        ));
        vibe.interaction_level = Some(InteractionLevel::Confirmed);
        vouch::sign(
            &project,
            "dev@example.com",
            &kp,
            "vibe",
            &mut vibe,
            Occasion::New,
        );
        project.register_member("vibe", vibe).unwrap();
        joy_core::store::save_project(dir.path(), &project).unwrap();

        let spec = |chosen| HostTurnSpec {
            root: dir.path(),
            member: "vibe",
            turn_id: "m-3",
            prompt: "full".into(),
            prompt_delta: None,
            level_override: chosen,
            delegator: "dev@example.com",
        };
        // the person asks for more than the project allows: clamped
        let outcome = run_host_turn(spec(Some(InteractionLevel::Autonomous)), |req| {
            assert_eq!(req.level, InteractionLevel::Confirmed);
            Ok(TurnOutcome::default())
        });
        assert!(outcome.notice.is_empty(), "{}", outcome.notice);
        assert!(outcome.reason.is_empty(), "{}", outcome.reason);
        // and for less: as asked
        run_host_turn(spec(Some(InteractionLevel::Proposing)), |req| {
            assert_eq!(req.level, InteractionLevel::Proposing);
            Ok(TurnOutcome::default())
        });

        // the level is raised by hand, without a signature
        let mut project = joy_core::store::load_project(dir.path()).unwrap();
        project.member_by_key_mut("vibe").unwrap().interaction_level =
            Some(InteractionLevel::Autonomous);
        joy_core::store::save_project(dir.path(), &project).unwrap();
        let outcome = run_host_turn(spec(None), |_req| panic!("the agent must not run"));
        assert!(
            outcome.notice.contains("@vibe did not run") && outcome.notice.contains("signature"),
            "{}",
            outcome.notice
        );
        assert_eq!(outcome.reason, "not-allowed");
    }

    #[test]
    fn the_wire_shape_reuses_the_fields_the_clients_already_read() {
        let tool = WireActivity::of(
            "m-1",
            &TurnActivity::Tool {
                id: "t1".into(),
                title: "joy ls".into(),
                status: "completed".into(),
            },
        );
        assert_eq!(
            (
                tool.kind.as_str(),
                tool.text.as_str(),
                tool.tool.as_str(),
                tool.payload.as_str()
            ),
            ("turn-tool", "joy ls", "t1", "completed")
        );
        let chunk = WireActivity::of("m-1", &TurnActivity::Chunk { text: "hi".into() });
        assert_eq!(
            (chunk.kind.as_str(), chunk.text.as_str()),
            ("turn-chunk", "hi")
        );
        // every event names its turn, camelCase on the wire (JAPP-0278-A2)
        let wire = serde_json::to_value(&chunk).expect("json");
        assert_eq!(wire["turnId"], "m-1");
    }

    #[test]
    fn the_gate_rides_the_one_wire_shape() {
        // JOY-028A-DC: the question to the present person travels the
        // same wire as every other live event, asked and then settled
        let mut question = GateQuestion {
            id: 7,
            call: "t1".into(),
            title: "bash: rm -rf target".into(),
            options: vec![
                GateOption {
                    id: "y".into(),
                    name: "Allow".into(),
                    kind: "allow_once".into(),
                },
                GateOption {
                    id: "n".into(),
                    name: "Reject".into(),
                    kind: "reject_once".into(),
                },
            ],
            answered: None,
        };
        let asked = WireActivity::of("m-1", &TurnActivity::Gate(question.clone()));
        assert_eq!(
            (
                asked.kind.as_str(),
                asked.text.as_str(),
                asked.tool.as_str()
            ),
            ("turn-gate", "bash: rm -rf target", "7")
        );
        let payload: serde_json::Value = serde_json::from_str(&asked.payload).expect("json");
        assert_eq!(payload["call"], "t1");
        assert_eq!(
            payload["options"],
            serde_json::json!([
                { "id": "y", "name": "Allow", "kind": "allow_once" },
                { "id": "n", "name": "Reject", "kind": "reject_once" },
            ])
        );
        assert!(payload["answered"].is_null());
        // the settled question carries the answer word on the same shape
        question.answered = Some("allowed (person)");
        let settled = WireActivity::of("m-1", &TurnActivity::Gate(question));
        let payload: serde_json::Value = serde_json::from_str(&settled.payload).expect("json");
        assert_eq!(payload["answered"], "allowed (person)");
        assert_eq!(settled.tool, "7");
    }

    #[test]
    fn a_finished_turn_records_what_it_cost() {
        // JAPP-016A-E0: the popover lost tokens and cost when the turn
        // moved out of the engine loop and each host kept only the
        // activity block.
        let out = TurnOutcome {
            reply: "da".into(),
            tool_steps: 2,
            cost_cents: Some(7),
            tokens: Some(1234),
            model: Some("mistral-medium".into()),
            ..Default::default()
        };
        let details = turn_details(&out, InteractionLevel::Autonomous)
            .expect("a turn that reports something keeps a record");
        assert!(details.contains("1234"), "{details}");
        assert!(details.contains("mistral-medium"), "{details}");
        assert!(details.contains("autonomous"), "{details}");
        let bare = TurnOutcome {
            reply: "da".into(),
            ..Default::default()
        };
        assert!(turn_details(&bare, InteractionLevel::Proposing).is_some());
    }

    #[test]
    fn the_budget_notice_names_the_member_and_the_way_out() {
        let note = budget_notice("vibe");
        assert!(note.starts_with("@vibe "), "{note}");
        assert!(note.contains("Settings"), "{note}");
        // the refusal carries the sentence unchanged and its word
        let refusal = budget_refusal("vibe");
        assert_eq!(refusal.notice, note);
        assert_eq!(refusal.reason, "budget-used-up");
        assert!(refusal.reply.is_empty());
    }

    #[test]
    fn humanize_strips_container_prefix_and_tags() {
        let raw = "acp chat turn in joyint-project-abc: <vibe_stop_event>ReadTimeout on upstream</vibe_stop_event>";
        assert_eq!(
            humanize_turn_error("vibe", raw),
            "@vibe could not finish: ReadTimeout on upstream"
        );
    }

    #[test]
    fn a_price_limit_stop_points_at_settings_without_a_figure() {
        let raw = "acp chat turn in joyint-project-5be53877: \
                   <vibe_stop_event>Price limit exceeded: $0.0728 > $0.05</vibe_stop_event>";
        let msg = humanize_turn_error("vibe", raw);
        assert!(!msg.contains("joyint-project"), "leaked container: {msg}");
        assert!(
            !msg.contains('<') && !msg.contains('>'),
            "leaked tags: {msg}"
        );
        assert!(!msg.contains("$0.05"), "echoed the raw limit: {msg}");
        assert!(msg.contains("spend limit"), "missing the reason: {msg}");
        assert!(
            msg.contains("Settings"),
            "missing the settings pointer: {msg}"
        );
        assert!(msg.starts_with("@vibe"), "missing the mention: {msg}");
    }

    #[test]
    fn a_generic_error_degrades_to_a_short_tag_free_line() {
        let msg = humanize_turn_error(
            "vibe",
            "chat turn in joyint-project-x: <err>connection reset by peer</err>",
        );
        assert_eq!(msg, "@vibe could not finish: connection reset by peer");
    }

    #[test]
    fn humanize_never_posts_an_empty_reason() {
        assert_eq!(
            humanize_turn_error("qwen", "<only><tags></tags></only>"),
            "@qwen could not finish. Try again."
        );
    }
}
