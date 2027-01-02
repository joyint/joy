// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The lane-and-session machine: one code for chat turns (desktop and platform)
//! and job rounds.
//!
//! * A LANE is one long-lived agent process with one ACP connection, keyed by
//!   the host (platform: project+adapter, desktop: project root+entrypoint).
//!   Its config FINGERPRINT (key, model, adapter) is checked: a change respawns
//!   the lane so no turn runs with a stale secret.
//! * ONE SESSION PER CHAT inside a lane, one prompt at a time per chat; turns of
//!   different chats run side by side. A live session gets only what it does
//!   not know yet, a fresh one the full transcript (`.joy/chats` is the truth,
//!   the agent session a cache).
//! * With [`LaneConfig::store`] the sessions outlive the process: a new one
//!   resumes or loads them where the agent offers it ([`store`]).
//! * A dead lane (container stop, process exit) is normal: the next turn
//!   respawns once.
//!
//! Hosts supply what differs as data: the spawn command (registry entrypoint,
//! or bridged through a long-lived `docker exec`), a prepare hook for the spawn
//! descriptor, a preamble for fresh sessions.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use agent_client_protocol::schema::v1::SetSessionModeRequest;
use agent_client_protocol::schema::v1::{
    CancelNotification, ContentBlock, Cost, Implementation, InitializeRequest, LoadSessionRequest,
    NewSessionRequest, PermissionOptionId, PermissionOptionKind, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    ResumeSessionRequest, SelectedPermissionOutcome, SessionConfigKind, SessionConfigOption,
    SessionConfigSelectOptions, SessionId, SessionModeState, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, StopReason, TextContent, ToolKind,
};
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::{AcpAgent, Agent, ConnectionTo};
use joy_chat::turns::PromptLines;
use std::str::FromStr;
use tokio::sync::{mpsc, oneshot};

use crate::turn_engine::{TurnActivity, TurnOutcome, TurnSink, WireActivity};

// The questions a turn puts to its present person: the registry and the answer
// vocabulary, in their own file.
mod gate;
mod store;
mod wire;
pub use gate::{answer_from_person, GateChoice, OpenGate, PresentPerson, TurnGate};
use gate::{gate_question, offers_allow};
pub use store::{read_store, LaneStore, StoredSession};

/// What the `tool_call` notification said about a call, so the permission
/// request that follows can be judged on facts: vibe sends title, kind and
/// rawInput null in the request and names them only in the notification.
#[derive(Default, Clone)]
pub struct KnownCall {
    pub title: Option<String>,
    pub raw_input: Option<serde_json::Value>,
    /// The ACP tool kind as it goes over the wire ("read", "execute", …).
    pub kind: Option<String>,
    /// The text blocks the call carried as its content. A tool may hand
    /// a document over this way (Claude's plan rides its "Approve Plan"
    /// call), so the record keeps them for `crate::adapter_behaviour`.
    pub content: Vec<String>,
}

/// The value the spawn descriptor sets for `var` (the adapter's state directory
/// variable), as environment entry or, behind `docker exec`, as `--env
/// VAR=value`. None when the host leaves the tool its own home.
fn state_dir_of(agent: &AcpAgent, var: &str) -> Option<PathBuf> {
    let agent_client_protocol::schema::v1::McpServer::Stdio(server) = agent.server() else {
        return None;
    };
    let prefix = format!("{var}=");
    server
        .env
        .iter()
        .find(|entry| entry.name == var)
        .map(|entry| PathBuf::from(&entry.value))
        .or_else(|| {
            server
                .args
                .iter()
                .find_map(|arg| arg.strip_prefix(&prefix))
                .map(PathBuf::from)
        })
        .filter(|dir| !dir.as_os_str().is_empty())
}

/// The tool's state directory: what the host set, else (host leaves the tool
/// its own home) `var` of this process, else the tool's default under the
/// person's home (vibe: `~/.vibe`).
fn lane_state_dir(agent: &AcpAgent, adapter: &str, var: &str) -> Option<PathBuf> {
    state_dir_of(agent, var)
        .or_else(|| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|dir| !dir.as_os_str().is_empty())
        })
        .or_else(|| match adapter {
            "vibe" => std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".vibe")),
            _ => None,
        })
}

/// An ACP tool kind as its wire string, the form the shared policy
/// classifies on.
pub fn wire_kind(kind: impl Into<Option<ToolKind>>) -> Option<String> {
    serde_json::to_value(kind.into()?)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
}

// The live view rides the shared TurnSink: streamed activity and the questions
// to the present person (gates). The lane owns ordered delivery and the drain;
// the host owns only the transport of one WireActivity. The waiting state is
// the client's persisted turn message, never a wire event.

/// How a turn ends when the agent refused it until its login (ACP
/// `AuthRequired`, -32000): no reply, and the record names the cause, so the
/// client can say what the person has to do instead of a failure line.
pub const ENDED_AUTH_REQUIRED: &str = "auth-required";

fn wants_login(error: &agent_client_protocol::Error) -> bool {
    error.code == agent_client_protocol::schema::v1::ErrorCode::AuthRequired
}

fn login_required_outcome() -> TurnOutcome {
    Collected {
        ended: Some(ENDED_AUTH_REQUIRED.to_string()),
        ..Default::default()
    }
    .into_outcome()
}

/// Everything one ACP session produced so far.
#[derive(Default)]
pub struct Collected {
    pub reply: String,
    pub thoughts: String,
    /// One row per tool call, in call order, gate answer included.
    pub tools: Vec<crate::activity::ToolStep>,
    /// toolCallId -> its row in `tools`. One call can arrive in several
    /// notifications (vibe announces a bare "bash", then names the command
    /// under the same id); a later one UPDATES its row.
    pub tool_rows: HashMap<String, usize>,
    /// Answered permissions that matched no call (an agent that asks
    /// without announcing first). Normally empty.
    pub permissions: Vec<(String, String)>,
    /// toolCallId -> what its `tool_call` notification carried.
    pub tool_calls: HashMap<String, KnownCall>,
    /// How the host ended the turn, if it had to (see `Activity::ended`).
    pub ended: Option<String>,
    /// The newest ACP UsageUpdate cost (CUMULATIVE per session). A chat lane
    /// turns it into a per-turn delta; a job round is one fresh session, so
    /// there it IS the round total.
    pub cost: Option<Cost>,
    /// Tokens used, same UsageUpdate, same cumulative semantics.
    pub used: u64,
    /// Non-text content blocks the agent sent: recorded as facts, never
    /// dropped.
    pub contents: Vec<crate::activity::ContentInfo>,
    /// The newest protocol plan (ACP `plan` update): the whole list each
    /// time, so the newest replaces the last.
    pub plan_entries: Vec<crate::adapter_behaviour::PlanItem>,
    /// The turn's plan in the one shape, set when the turn ends by the
    /// tool's behaviour (`crate::adapter_behaviour`).
    pub plan: Option<String>,
}

/// Cents to bill for a turn: the session's CUMULATIVE cost in rounded cents
/// minus the cents already billed. Remainders of sub-cent turns carry forward;
/// the loss is at most half a cent per SESSION.
fn turn_cents(cumulative_amount: f64, billed_cents: u64) -> u64 {
    ((cumulative_amount.max(0.0) * 100.0).round() as u64).saturating_sub(billed_cents)
}

impl Collected {
    /// What the correlated `tool_call` notification said about this id,
    /// or nothing when the call was never announced.
    pub fn known(&self, call_id: &str) -> KnownCall {
        self.tool_calls.get(call_id).cloned().unwrap_or_default()
    }

    /// Every announced call in CALL order (the map is keyed by id; the
    /// row index says when it was announced), for a behaviour that wants
    /// the last write or the one plan hand-over.
    pub fn calls_in_order(&self) -> Vec<&KnownCall> {
        let mut ids: Vec<(&String, &usize)> = self.tool_rows.iter().collect();
        ids.sort_by_key(|(_, at)| **at);
        ids.into_iter()
            .filter_map(|(id, _)| self.tool_calls.get(id))
            .collect()
    }

    /// The announced calls that were allowed and ran to the end, in CALL
    /// order: a refused, failed or unfinished call changed nothing, so a
    /// behaviour that acts on what a call says must not act on it.
    pub fn completed_calls_in_order(&self) -> Vec<&KnownCall> {
        let mut ids: Vec<(&String, &usize)> = self.tool_rows.iter().collect();
        ids.sort_by_key(|(_, at)| **at);
        ids.into_iter()
            .filter(|(_, at)| {
                let step = &self.tools[**at];
                step.status.eq_ignore_ascii_case("completed")
                    && step
                        .answered
                        .as_deref()
                        .is_none_or(|answer| answer.starts_with("allowed"))
            })
            .filter_map(|(id, _)| self.tool_calls.get(id))
            .collect()
    }

    /// Record an answered permission on the CALL it opens; only an answer with
    /// no call keeps its own row.
    ///
    /// PAIRED with the app shell's gatedSteps
    /// (packages/app/shell/src/shell/liveGates.ts): change both or neither.
    pub fn record_permission(&mut self, call_id: &str, title: String, answered: &str) {
        match self.tool_rows.get(call_id).copied() {
            Some(at) => self.tools[at].answered = Some(answered.to_string()),
            None => self.permissions.push((title, answered.to_string())),
        }
    }

    /// The finished record: reply, denied count and the persisted activity
    /// block via `crate::activity`. Cost and tokens are the caller's: a lane
    /// turns the cumulative usage into a per-turn delta, a round takes it
    /// whole, a local desktop turn has none.
    pub fn into_outcome(self) -> TurnOutcome {
        let tool_steps = self.tools.len() as u32;
        let denied = self
            .tools
            .iter()
            .filter_map(|step| step.answered.as_deref())
            .chain(self.permissions.iter().map(|(_, answer)| answer.as_str()))
            // every refusal word: the policy's, the person's, no answer
            .filter(|answer| answer.starts_with("denied"))
            .count() as u32;
        let details = crate::activity::Activity {
            thoughts: self.thoughts,
            tools: self.tools,
            permissions: self.permissions,
            contents: self.contents,
            ended: self.ended,
            plan: self.plan,
        }
        .to_details_json();
        TurnOutcome {
            reply: self.reply.trim().to_string(),
            details,
            tool_steps,
            denied,
            ..Default::default()
        }
    }
}

/// What a non-text content block IS, as record and live view show it: kind for
/// the icon, one human label with name/MIME/size. The payload itself is not
/// carried.
fn content_info(block: &ContentBlock) -> crate::activity::ContentInfo {
    fn human_size(bytes: usize) -> String {
        if bytes >= 1_000_000 {
            format!("{:.1} MB", bytes as f64 / 1_000_000.0)
        } else if bytes >= 1_000 {
            format!("{} kB", bytes / 1_000)
        } else {
            format!("{bytes} B")
        }
    }
    /// base64 payload -> approximate decoded size
    fn b64_size(data: &str) -> usize {
        data.len() * 3 / 4
    }
    let (kind, parts): (&str, Vec<String>) = match block {
        ContentBlock::Image(image) => (
            "image",
            vec![image.mime_type.clone(), human_size(b64_size(&image.data))],
        ),
        ContentBlock::Audio(audio) => (
            "audio",
            vec![audio.mime_type.clone(), human_size(b64_size(&audio.data))],
        ),
        ContentBlock::Resource(resource) => match &resource.resource {
            agent_client_protocol::schema::v1::EmbeddedResourceResource::TextResourceContents(
                text,
            ) => (
                "resource",
                [
                    Some(text.uri.clone()),
                    text.mime_type.clone(),
                    Some(human_size(text.text.len())),
                ]
                .into_iter()
                .flatten()
                .collect(),
            ),
            agent_client_protocol::schema::v1::EmbeddedResourceResource::BlobResourceContents(
                blob,
            ) => (
                "resource",
                [
                    Some(blob.uri.clone()),
                    blob.mime_type.clone(),
                    Some(human_size(b64_size(&blob.blob))),
                ]
                .into_iter()
                .flatten()
                .collect(),
            ),
            // non_exhaustive: an unknown payload still leaves a trace
            _ => ("resource", vec!["unknown resource payload".to_string()]),
        },
        ContentBlock::ResourceLink(link) => (
            "link",
            [
                Some(link.title.clone().unwrap_or_else(|| link.name.clone())),
                Some(link.uri.clone()),
                link.mime_type.clone(),
                link.size.map(|s| human_size(s.max(0) as usize)),
            ]
            .into_iter()
            .flatten()
            .collect(),
        ),
        // ContentBlock is non_exhaustive: an unknown kind still leaves
        // its trace instead of vanishing.
        _ => ("content", vec!["unknown content block".to_string()]),
    };
    crate::activity::ContentInfo {
        kind: kind.to_string(),
        label: parts.join(" · "),
    }
}

/// Fold one session notification into the collected state and return the live
/// activity it produced. The CALLER routes the events: a chat turn queues them
/// on its ordered wire, a job round drops them.
pub fn collect_notification(state: &mut Collected, update: SessionUpdate) -> Vec<TurnActivity> {
    let mut events = Vec::new();
    let mut stream = |event: TurnActivity| events.push(event);
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
            ContentBlock::Text(text) => {
                state.reply.push_str(&text.text);
                stream(TurnActivity::Chunk { text: text.text });
            }
            other => {
                // Never dropped: the FACT goes on record and wire.
                let info = content_info(&other);
                state.contents.push(info.clone());
                stream(TurnActivity::Content {
                    kind: info.kind,
                    label: info.label,
                });
            }
        },
        SessionUpdate::AgentThoughtChunk(chunk) => match chunk.content {
            ContentBlock::Text(text) => {
                state.thoughts.push_str(&text.text);
                stream(TurnActivity::Thought { text: text.text });
            }
            other => {
                let info = content_info(&other);
                state.contents.push(info.clone());
                stream(TurnActivity::Content {
                    kind: info.kind,
                    label: info.label,
                });
            }
        },
        SessionUpdate::ToolCall(call) => {
            let row_id = call.tool_call_id.0.to_string();
            let status = format!("{:?}", call.status);
            tracing::debug!(title = %call.title, status = %status, "acp tool call");
            match state.tool_rows.get(&row_id).copied() {
                Some(at) => {
                    state.tools[at].title = call.title.clone();
                    state.tools[at].status = status.clone();
                }
                None => {
                    let at = state.tools.len();
                    state.tool_rows.insert(row_id.clone(), at);
                    state.tools.push(crate::activity::ToolStep::new(
                        call.title.clone(),
                        status.clone(),
                    ));
                }
            }
            // Index the command by id so a following permission request
            // can recover what is about to run.
            state.tool_calls.insert(
                row_id.clone(),
                KnownCall {
                    title: Some(call.title.clone()),
                    raw_input: call.raw_input.clone(),
                    kind: wire_kind(call.kind),
                    content: content_texts(&call.content),
                },
            );
            stream(TurnActivity::Tool {
                id: row_id,
                title: call.title,
                status: status.to_lowercase(),
            });
        }
        SessionUpdate::ToolCallUpdate(update) => {
            let row_id = update.tool_call_id.0.to_string();
            if let Some(at) = state.tool_rows.get(&row_id).copied() {
                if let Some(status) = update.fields.status {
                    state.tools[at].status = format!("{status:?}");
                }
                if let Some(title) = update.fields.title.clone() {
                    state.tools[at].title = title;
                }
            }
            let entry = state.tool_calls.entry(row_id.clone()).or_default();
            if update.fields.title.is_some() {
                entry.title = update.fields.title.clone();
            }
            if update.fields.raw_input.is_some() {
                entry.raw_input = update.fields.raw_input.clone();
            }
            if let Some(kind) = update.fields.kind.and_then(wire_kind) {
                entry.kind = Some(kind);
            }
            if let Some(content) = &update.fields.content {
                let texts = content_texts(content);
                if !texts.is_empty() {
                    entry.content = texts;
                }
            }
            stream(TurnActivity::Tool {
                title: update
                    .fields
                    .title
                    .clone()
                    .unwrap_or_else(|| row_id.clone()),
                id: row_id,
                status: update
                    .fields
                    .status
                    .map(|s| format!("{s:?}").to_lowercase())
                    .unwrap_or_else(|| "update".into()),
            });
        }
        // The session's cumulative spend: keep the newest. Cost is optional per
        // adapter, tokens are not, so an update that omits the cost must not
        // erase the last one.
        SessionUpdate::UsageUpdate(usage) => {
            if usage.cost.is_some() {
                state.cost = usage.cost;
            }
            state.used = usage.used;
        }
        // The protocol's own plan (Claude renders its todo list this
        // way): the whole list every time, so the newest replaces the
        // last, on record and on the wire alike.
        SessionUpdate::Plan(plan) => {
            state.plan_entries = plan
                .entries
                .iter()
                .map(|entry| crate::adapter_behaviour::PlanItem {
                    content: entry.content.clone(),
                    // the wire words (`in_progress`), not the Rust names
                    status: wire_word(&entry.status),
                    priority: wire_word(&entry.priority),
                })
                .collect();
            stream(TurnActivity::Plan {
                text: crate::adapter_behaviour::plan_entries_markdown(&state.plan_entries),
            });
        }
        _ => {}
    }
    events
}

/// A wire enum as its wire string (`in_progress`, `high`), the words the
/// record and the app share; the Rust name is the fallback.
fn wire_word<T: serde::Serialize + std::fmt::Debug>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{value:?}").to_lowercase())
}

/// Queue one event onto the live wire of the turn running on session
/// `sid`, if one listens. Looked up per event and never kept: a held
/// sender would keep the turn loop's drain open.
fn queue_live(
    live: &Mutex<HashMap<String, mpsc::UnboundedSender<TurnActivity>>>,
    sid: &str,
    event: TurnActivity,
) {
    if let Some(wire) = live.lock().unwrap_or_else(|e| e.into_inner()).get(sid) {
        // queue only: the turn loop delivers in order and drains before it
        // responds
        let _ = wire.send(event);
    }
}

fn content_texts(content: &[agent_client_protocol::schema::v1::ToolCallContent]) -> Vec<String> {
    use agent_client_protocol::schema::v1::ToolCallContent;
    content
        .iter()
        .filter_map(|block| match block {
            ToolCallContent::Content(inner) => match &inner.content {
                ContentBlock::Text(text) => Some(text.text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

pub struct PermissionAnswer {
    /// The option to select; None answers Cancelled.
    pub selected: Option<PermissionOptionId>,
    pub title: String,
    /// "allowed" | "allowed (joy)" | "denied" | "allowed (person)" |
    /// "denied (person)" | "denied (no answer)" | "escalated to operator":
    /// the vocabulary the activity block renders.
    pub answered: &'static str,
    /// Set when a HUMAN must decide (job rounds: a request without an
    /// allow option is a gate escalation).
    pub question: Option<String>,
    /// The verdict; the lane branches on this, never on the word.
    pub decision: joy_chat::model::permission::Decision,
}

/// The ACP response that selects `selected`, or answers Cancelled.
fn permission_response(selected: Option<PermissionOptionId>) -> RequestPermissionResponse {
    match selected {
        Some(option_id) => RequestPermissionResponse::new(RequestPermissionOutcome::Selected(
            SelectedPermissionOutcome::new(option_id),
        )),
        None => RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled),
    }
}

fn pick_option(
    request: &RequestPermissionRequest,
    wanted: impl AsRef<[PermissionOptionKind]>,
) -> Option<PermissionOptionId> {
    request
        .options
        .iter()
        .find(|o| wanted.as_ref().contains(&o.kind))
        .map(|o| o.option_id.clone())
}

/// The option a refusal selects: the agent's reject option, or its first
/// option when it worded them oddly (never Cancelled just for that). The
/// policy's deny and the person's decline pick the same way.
fn reject_option(request: &RequestPermissionRequest) -> Option<PermissionOptionId> {
    pick_option(
        request,
        [
            PermissionOptionKind::RejectOnce,
            PermissionOptionKind::RejectAlways,
        ],
    )
    .or_else(|| request.options.first().map(|o| o.option_id.clone()))
}

/// joy allows a call itself with "allow once" only, never "allow always" (the
/// tool would remember it beyond the turn and level). Without an allow-once
/// option: the first option unless it is "allow always", else Cancelled (None).
fn allow_option(request: &RequestPermissionRequest) -> Option<PermissionOptionId> {
    pick_option(request, [PermissionOptionKind::AllowOnce]).or_else(|| {
        request
            .options
            .iter()
            .find(|o| o.kind != PermissionOptionKind::AllowAlways)
            .map(|o| o.option_id.clone())
    })
}

/// A CHAT turn's permission: the shared policy under the turn's mode. joy is
/// ALWAYS allowed, even in plan mode. Facts missing from the request come from
/// the correlated notification. A Deny rejects without a present person; with
/// `TurnRequest.present` the lane asks them (`TurnGate`) until the turn is
/// cancelled.
pub fn answer_chat_permission(
    mode: joy_chat::model::AgentMode,
    request: &RequestPermissionRequest,
    known: &KnownCall,
) -> PermissionAnswer {
    use joy_chat::model::permission::{self, Decision, ToolAction};
    // The KIND decides read vs. edit vs. mutating, and an absent kind means
    // "mutating", so falling back to the notification is required: without it
    // every vibe tool call, a plain file read included, is refused at the
    // proposing level.
    let wire = wire_kind(request.tool_call.fields.kind).or_else(|| known.kind.clone());
    let (cmd_title, cmd_raw) = {
        let req_title = request.tool_call.fields.title.clone();
        let req_raw = request.tool_call.fields.raw_input.clone();
        if req_title.is_some() || req_raw.is_some() {
            (req_title, req_raw)
        } else {
            (known.title.clone(), known.raw_input.clone())
        }
    };
    let title = cmd_title.clone().unwrap_or_else(|| "tool call".into());
    let is_joy = permission::command_invokes_joy(cmd_title.as_deref(), cmd_raw.as_ref());
    let decision =
        permission::permission_decision(mode, ToolAction::from_wire(wire.as_deref()), is_joy);
    let selected = if decision == Decision::Allow {
        allow_option(request)
    } else {
        reject_option(request)
    };
    // an allow the agent offered no once-option for is not granted
    let allow = decision == Decision::Allow && selected.is_some();
    let decision = if allow {
        Decision::Allow
    } else {
        Decision::Deny
    };
    let answered = if !allow {
        "denied"
    } else if is_joy {
        "allowed (joy)"
    } else {
        "allowed"
    };
    PermissionAnswer {
        selected,
        title,
        answered,
        question: None,
        decision,
    }
}

/// A JOB round's permission: the job's level answers as for an unattended chat
/// turn (`answer_chat_permission`); joy itself is always allowed. A request
/// WITHOUT an allow option is a gate escalation: the round ends cleanly and the
/// question goes to the operator.
pub fn answer_job_permission(
    mode: joy_chat::model::AgentMode,
    request: &RequestPermissionRequest,
    known: &KnownCall,
) -> PermissionAnswer {
    if offers_allow(request) {
        return answer_chat_permission(mode, request, known);
    }
    let title = request
        .tool_call
        .fields
        .title
        .clone()
        .or_else(|| known.title.clone())
        .unwrap_or_else(|| "tool call".into());
    PermissionAnswer {
        selected: None,
        title: title.clone(),
        answered: "escalated to operator",
        question: Some(title),
        decision: joy_chat::model::permission::Decision::Deny,
    }
}

/// How a lane's agent process comes to life. Everything here is DATA the
/// host supplies; the machine never guesses.
#[derive(Clone)]
pub struct LaneConfig {
    /// The full command line (the registry entrypoint, locally or behind
    /// `docker exec`), parsed by `AcpAgent::from_str`.
    pub command: String,
    /// The registry id of the tool behind the command ("vibe", "claude", …):
    /// picks the behaviour that normalises the tool's deviations
    /// (`crate::adapter_behaviour`). Unknown or empty gets the protocol's own.
    pub adapter: String,
    /// Working directory for new sessions (the repo checkout).
    pub cwd: PathBuf,
    /// ACP client_info. REQUIRED in practice: vibe-acp forwards it to the
    /// Mistral API as request metadata, and Mistral rejects empty values.
    pub client_name: String,
    pub client_version: String,
    /// Prepended once to a fresh session's first prompt (the desktop
    /// leads with its in-app posture; the platform's agents read theirs
    /// from the repo).
    pub fresh_preamble: Option<String>,
    /// Host hook over the parsed agent before it connects: the desktop injects
    /// the delegated JOY_SESSION, the git identity and the tool's state
    /// directory into the spawn descriptor.
    pub prepare: Option<Arc<dyn Fn(AcpAgent) -> AcpAgent + Send + Sync>>,
    /// File that keeps the sessions of this lane ([`LaneStore`]), in a directory
    /// that exists. None: memory only.
    pub store: Option<PathBuf>,
}

#[derive(Clone)]
pub struct TurnRequest {
    pub chat_id: String,
    /// The message id of the turn: every event this turn streams names it, so
    /// the client attaches by identity, not arrival.
    pub turn_id: String,
    pub prompt_full: String,
    pub prompt_delta: Option<String>,
    pub mode: joy_chat::model::AgentMode,
    /// Per-message spend cap in cents; 0 disables it. The lane watches the
    /// turn's cumulative ACP cost and cancels the session once this turn's
    /// delta crosses the cap.
    pub max_price_cents: u64,
    /// Live activity out while the turn runs: the shared delivery contract
    /// (ordered, drained before the result returns).
    pub activity: Option<Arc<dyn TurnSink>>,
    /// The person the turn runs for, when the host has them attached: a tool
    /// call the policy does not grant is put to them over the live wire and
    /// awaited. None asks nobody, and every Deny rejects.
    pub present: Option<PresentPerson>,
    /// The pinned model, set on the session via `session/set_config_option`
    /// (config id `model`); the env default is not enough, because an agent
    /// with persisted per-chat state keeps its previous model. None = the
    /// agent's default.
    pub model: Option<String>,
    /// The chat in single lines. None: the turn runs on `prompt_full` and
    /// `prompt_delta`.
    pub lines: Option<PromptLines>,
    /// Called once when the tool is ready for the prompt.
    pub ready: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// What a lane answers a queued turn. The reason a lane failed travels with the
/// answer to the turns that waited on THAT lane, never through state shared
/// between lanes.
enum Answer {
    /// The turn ran: its outcome or its own error, returned as is.
    Turn(anyhow::Result<TurnOutcome>),
    /// The lane failed before it ran the turn, or while running it: the
    /// turn may respawn the lane once; the text names why.
    LaneDown(String),
}

/// The turn of one chat that runs or waits in a lane; the next turn of the chat
/// starts once every holder is gone.
type Seat = Arc<tokio::sync::OwnedMutexGuard<()>>;

struct QueuedTurn {
    /// None: only start the tool.
    request: Option<TurnRequest>,
    seat: Option<Seat>,
    respond: oneshot::Sender<Answer>,
    /// The longest silence the agent may keep once the lane has taken the turn;
    /// the lane measures it, not the waiter.
    idle: std::time::Duration,
}

/// A running turn's pulse: silence, not wall clock, ends a turn. The LANE
/// creates it when it takes the turn and measures every step: initialize on a
/// fresh lane, session/new, model and mode (each answer touches it), then the
/// prompt (every notification and request of the session touches it).
/// Setup-step notifications do NOT touch it: they are matched by session id and
/// a new chat has none before session/new answers. Queue waiting is never
/// silence. Live-view deliveries are bounded separately: one idle span each in
/// the prompt, one for the whole tail after it, never past TURN_HARD_LIMIT.
pub struct Liveness {
    taken: std::time::Instant,
    last: Mutex<std::time::Instant>,
    /// Flipped once the lane cancels the agent's turn (idle span or spend cap),
    /// so a question waiting for its person ends with it. A watch, so late
    /// waiters read it too. One per taken turn.
    cancelled: tokio::sync::watch::Sender<bool>,
}

impl Liveness {
    fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            taken: now,
            last: Mutex::new(now),
            cancelled: tokio::sync::watch::channel(false).0,
        }
    }
    fn touch(&self) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = std::time::Instant::now();
    }
    fn silent_for(&self) -> std::time::Duration {
        self.last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
    }
    /// When the turn will have been silent for `idle`, or will have run
    /// for TURN_HARD_LIMIT, as of the last touch: whichever comes first.
    fn deadline(&self, idle: std::time::Duration) -> tokio::time::Instant {
        let last = *self.last.lock().unwrap_or_else(|e| e.into_inner());
        let hard = self.taken + TURN_HARD_LIMIT;
        // an idle span past what an Instant can hold is the hard limit
        tokio::time::Instant::from_std(
            last.checked_add(idle)
                .map_or(hard, |silent| silent.min(hard)),
        )
    }
    fn expired(&self, idle: std::time::Duration) -> bool {
        self.deadline(idle) <= tokio::time::Instant::now()
    }
    /// One idle span from now, never past TURN_HARD_LIMIT: the bound of
    /// a delivery to the live view.
    fn span_from_now(&self, idle: std::time::Duration) -> tokio::time::Instant {
        let hard = self.taken + TURN_HARD_LIMIT;
        tokio::time::Instant::from_std(
            std::time::Instant::now()
                .checked_add(idle)
                .map_or(hard, |span| span.min(hard)),
        )
    }
}

/// Await work while the lane's deadline holds: None once `deadline` has passed
/// (work dropped). The deadline is re-read when reached, so a touch in between
/// moves it. Ready work wins over a deadline that passed meanwhile.
async fn before<T>(
    deadline: impl Fn() -> tokio::time::Instant,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            done = &mut work => return Some(done),
            _ = tokio::time::sleep_until(deadline()) => {
                if deadline() <= tokio::time::Instant::now() {
                    return None;
                }
            }
        }
    }
}

/// One setup step (initialize, session/new, model, mode) awaited while the
/// agent is heard: None once silent for `idle` or past TURN_HARD_LIMIT. The
/// answer counts as the agent speaking.
async fn while_heard<T>(
    liveness: &Liveness,
    idle: std::time::Duration,
    step: impl std::future::Future<Output = T>,
) -> Option<T> {
    let answered = before(|| liveness.deadline(idle), step).await;
    if answered.is_some() {
        liveness.touch();
    }
    answered
}

/// How long the lane waits for the agent to answer an idle cancel with
/// what it has before the lane is declared dead.
const IDLE_CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(20);
/// The longest a turn may run in total, however lively (a runaway agent).
const TURN_HARD_LIMIT: std::time::Duration = std::time::Duration::from_secs(60 * 60);

struct Lane {
    /// Spawn-env identity (key, model, adapter): a change respawns the
    /// lane so turns never run with a stale secret.
    fingerprint: u64,
    tx: mpsc::UnboundedSender<QueuedTurn>,
}

/// The turn order of every chat with a turn running or waiting.
type Seats<K> = HashMap<(K, String), Weak<tokio::sync::Mutex<()>>>;

/// Per-process lane registry, keyed as the host scopes lanes (platform:
/// project+adapter; desktop: root+entrypoint). Dead lanes are cleaned up lazily
/// on the next turn.
pub struct LaneSet<K: std::hash::Hash + Eq + Clone> {
    lanes: Mutex<HashMap<K, Lane>>,
    seats: Mutex<Seats<K>>,
}

impl<K: std::hash::Hash + Eq + Clone> Default for LaneSet<K> {
    fn default() -> Self {
        Self {
            lanes: Mutex::new(HashMap::new()),
            seats: Mutex::new(HashMap::new()),
        }
    }
}

impl<K: std::hash::Hash + Eq + Clone> LaneSet<K> {
    /// Run one chat turn through the keyed lane, respawning once (a dead lane
    /// is normal, the second failure real). `idle` is the longest SILENCE, not
    /// the length: past it in the prompt the lane cancels and returns what
    /// streamed (`ended: idle-timeout`); no answer to the cancel, or silence in
    /// a setup step, ends the lane.
    pub async fn turn(
        &self,
        key: K,
        fingerprint: u64,
        config: &LaneConfig,
        request: TurnRequest,
        idle: std::time::Duration,
    ) -> anyhow::Result<TurnOutcome> {
        let seat = self.seat(&key, &request.chat_id).await;
        let mut request = request;
        request.ready = request.ready.map(once);
        self.run(&key, fingerprint, config, Some((request, seat)), idle)
            .await
    }

    /// Start the keyed lane's tool and initialize it, without a turn.
    pub async fn warm(
        &self,
        key: K,
        fingerprint: u64,
        config: &LaneConfig,
        idle: std::time::Duration,
    ) -> anyhow::Result<()> {
        self.run(&key, fingerprint, config, None, idle)
            .await
            .map(|_| ())
    }

    /// Wait until no earlier turn of the chat runs, in whatever lane.
    async fn seat(&self, key: &K, chat_id: &str) -> Seat {
        let order = {
            let mut seats = lock(&self.seats);
            seats.retain(|_, order| order.strong_count() > 0);
            let slot = seats.entry((key.clone(), chat_id.to_string()));
            let slot = slot.or_default();
            slot.upgrade().unwrap_or_else(|| {
                let order = Arc::new(tokio::sync::Mutex::new(()));
                *slot = Arc::downgrade(&order);
                order
            })
        };
        Arc::new(order.lock_owned().await)
    }

    async fn run(
        &self,
        key: &K,
        fingerprint: u64,
        config: &LaneConfig,
        turn: Option<(TurnRequest, Seat)>,
        idle: std::time::Duration,
    ) -> anyhow::Result<TurnOutcome> {
        // why the latest attempt's lane failed, from that lane's own answer
        let mut reason = String::new();
        for _attempt in 0..2 {
            let (respond, rx) = oneshot::channel();
            let (request, seat) = turn.clone().unzip();
            let queued = QueuedTurn {
                request,
                seat,
                respond,
                idle,
            };
            if let Err(why) = self.enqueue(key.clone(), fingerprint, config, queued) {
                reason = why;
                continue;
            }
            // The lane owns the clock: it cancels a silent agent, ends itself
            // on one that does not answer, and answers this turn either way. A
            // failed lane closes its queue BEFORE answering, so the next
            // attempt replaces it or joins one another turn started, never the
            // dying lane.
            match rx.await {
                Ok(Answer::Turn(result)) => return result,
                Ok(Answer::LaneDown(why)) => reason = why,
                // every lane end answers its turns; a responder dropped
                // unanswered means the thread itself was torn down
                Err(_recv_dropped) => reason = "the lane ended without answering".into(),
            }
        }
        anyhow::bail!("acp chat lane could not be established: {reason}")
    }

    /// Forget every lane whose key fails the predicate (the desktop drops
    /// a whole project's lanes when the person leaves it).
    pub fn retain(&self, mut keep: impl FnMut(&K) -> bool) {
        self.lanes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|key, _| keep(key));
    }

    /// Put the turn on the keyed lane, spawning a new one only when absent,
    /// stale-keyed or closed (a failed lane closes its queue first, so a retry
    /// never replaces a healthy lane). A fresh lane gets the turn queued BEFORE
    /// its thread starts, so a lane failing at once still answers with its
    /// reason. Err: the thread could not start.
    fn enqueue(
        &self,
        key: K,
        fingerprint: u64,
        config: &LaneConfig,
        mut queued: QueuedTurn,
    ) -> Result<(), String> {
        let mut lanes = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(lane) = lanes.get(&key) {
            if lane.fingerprint == fingerprint {
                match lane.tx.send(queued) {
                    Ok(()) => return Ok(()),
                    // the lane closed after it answered its last
                    // turns: this turn goes to a fresh one
                    Err(mpsc::error::SendError(back)) => queued = back,
                }
            }
        }
        lanes.remove(&key);
        let (tx, rx) = mpsc::unbounded_channel();
        // cannot fail: the receiver is still here
        let _ = tx.send(queued);
        spawn_lane_thread(config, rx)?;
        lanes.insert(key, Lane { fingerprint, tx });
        Ok(())
    }
}

/// The lane runs on its own thread and single-threaded runtime, so it works
/// under any caller's executor. Every way it ends (panic, failed runtime)
/// answers the running and queued turns with the reason; a thread that cannot
/// start is the Err. Make and drop the runtime on this thread only: dropping it
/// in an async context panics.
fn spawn_lane_thread(
    config: &LaneConfig,
    mut rx: mpsc::UnboundedReceiver<QueuedTurn>,
) -> Result<(), String> {
    let config = config.clone();
    let program = agent_program(&config.command);
    let shown = program.clone();
    std::thread::Builder::new()
        .name("acp-lane".into())
        .spawn(move || {
            let mut answering = Answering::default();
            let ended = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Err(e) => Ok(Err(format!("lane runtime: {e} (agent '{program}')"))),
                Ok(runtime) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    runtime.block_on(run_lane(config, &mut rx, &mut answering))
                })),
            };
            let reason = match ended {
                // the queue closed with nobody left to answer
                Ok(Ok(())) => "the lane closed".to_string(),
                Ok(Err(reason)) => reason,
                // the panic's own text went to stderr through the panic
                // hook; it may carry anything, so the reason names the
                // program only
                Err(_panic) => {
                    let reason = format!("the lane crashed (agent '{program}')");
                    eprintln!("joyint: acp lane ended: {reason}");
                    reason
                }
            };
            // closed BEFORE anyone is answered: a retrying turn cannot reach
            // this queue and goes to a fresh lane. Then drained: a turn sent
            // before the close is answered here.
            rx.close();
            for respond in answering.into_values() {
                let _ = respond.send(Answer::LaneDown(reason.clone()));
            }
            while let Some(queued) = rx.blocking_recv() {
                let _ = queued.respond.send(Answer::LaneDown(reason.clone()));
            }
        })
        .map(|_| ())
        .map_err(|e| format!("lane thread: {e} (agent '{shown}')"))
}

/// The responders of the turns a lane has taken and not yet answered.
type Answering = HashMap<u64, oneshot::Sender<Answer>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `call` for the first time only.
fn once(call: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() + Send + Sync> {
    let called = std::sync::atomic::AtomicBool::new(false);
    Arc::new(move || {
        if !called.swap(true, std::sync::atomic::Ordering::SeqCst) {
            call();
        }
    })
}

/// Which ways back into a saved session the agent offers.
#[derive(Clone, Copy)]
struct Offers {
    resume: bool,
    load: bool,
}

/// The session of one chat in the running tool.
struct Session {
    id: SessionId,
    /// The session modes the agent offers, so a turn can put it into the mode
    /// its level means.
    modes: Vec<String>,
    /// The model set on the session. None: the tool's own.
    pinned: Option<String>,
    /// The model the session runs on, as far as known.
    model: Option<String>,
    /// The message ids the session has seen. None: unknown.
    known: Option<BTreeSet<String>>,
    /// Came back from an earlier process and had no prompt since.
    reopened: bool,
}

impl Session {
    /// What the live session is told for `turn`. None: only a fresh session can
    /// take it.
    fn next_prompt(&self, turn: &TurnRequest) -> Option<String> {
        if self.pinned.is_some() && turn.model.is_none() {
            return None;
        }
        match &turn.lines {
            Some(lines) => Some(lines.without(self.known.as_ref()?)),
            // a member who never spoke replays the full transcript
            None => Some(
                turn.prompt_delta
                    .clone()
                    .unwrap_or_else(|| turn.prompt_full.clone()),
            ),
        }
    }
}

/// What a session has cost before the running turn. The agent names cumulative
/// values, so a turn costs the newest minus these. None: the next value the
/// agent names decides where the session stands.
#[derive(Clone, Copy, Default)]
struct Meter {
    cents: Option<u64>,
    tokens: Option<u64>,
    /// The cents billed before the session was reopened.
    saved: Option<u64>,
}

impl Meter {
    const NEW: Meter = Meter {
        cents: Some(0),
        tokens: Some(0),
        saved: None,
    };

    fn reopened(saved: Option<u64>) -> Self {
        Self {
            saved,
            ..Self::default()
        }
    }

    fn billed(&self) -> Option<u64> {
        self.cents.or(self.saved)
    }

    fn start(&mut self, cost: Option<&Cost>, used: u64) {
        if let (None, Some(cost)) = (self.cents, cost) {
            let named = turn_cents(cost.amount, 0);
            self.cents = Some(match self.saved {
                // below what was billed the agent counts from zero again
                Some(saved) if named < saved => 0,
                Some(saved) => saved,
                None => named,
            });
        }
        self.tokens.get_or_insert(used);
    }

    /// A prompt goes out. Everything a reopened session has named `before` is
    /// of earlier turns.
    fn begin(&mut self, before: Option<&Collected>, reopened: bool) {
        if let (true, Some(before)) = (reopened, before) {
            if let Some(cost) = &before.cost {
                self.cents = Some(turn_cents(cost.amount, 0));
            }
            if self.tokens.is_some() {
                self.tokens = Some(before.used);
            }
        }
    }

    /// The cents and tokens of the turn that ended. Remainders below a cent
    /// carry forward.
    fn bill(&mut self, state: &Collected) -> (Option<u64>, u64) {
        let cents = state.cost.as_ref().map(|cost| {
            let billed = self.cents.unwrap_or(0);
            let turn = turn_cents(cost.amount, billed);
            self.cents = Some(billed + turn);
            turn
        });
        let tokens = state.used.saturating_sub(self.tokens.unwrap_or(0));
        self.tokens = Some(state.used);
        (cents, tokens)
    }
}

/// How a turn left the lane.
struct Ran {
    answer: Answer,
    /// Why the lane takes no further turn. Turns already running end first.
    closing: Option<String>,
}

/// Why a turn ended before its prompt.
enum Stopped {
    /// The lane failed: the turn may go to a fresh one.
    Down(String),
    Login,
}

impl From<Stopped> for Ran {
    fn from(stopped: Stopped) -> Self {
        match stopped {
            Stopped::Down(reason) => Self {
                answer: Answer::LaneDown(reason.clone()),
                closing: Some(reason),
            },
            Stopped::Login => Self {
                answer: Answer::Turn(Ok(login_required_outcome())),
                closing: Some(
                    "an earlier turn on this lane needed a login and closed it".to_string(),
                ),
            },
        }
    }
}

struct RunningTurn<'a> {
    id: u64,
    /// The chat whose session counts what it knows.
    counted: Option<String>,
    _seat: Option<Seat>,
    work: Pin<Box<dyn Future<Output = Ran> + 'a>>,
}

/// The turns in progress, driven by the lane itself.
#[derive(Default)]
struct Running<'a>(VecDeque<RunningTurn<'a>>);

impl<'a> Running<'a> {
    async fn next(&mut self) -> (RunningTurn<'a>, Ran) {
        std::future::poll_fn(|cx| {
            for at in 0..self.0.len() {
                if let std::task::Poll::Ready(ran) = self.0[at].work.as_mut().poll(cx) {
                    if let Some(turn) = self.0.remove(at) {
                        return std::task::Poll::Ready((turn, ran));
                    }
                }
            }
            // another turn is asked first next time
            if self.0.len() > 1 {
                self.0.rotate_left(1);
            }
            std::task::Poll::Pending
        })
        .await
    }
}

/// One running tool: what its sessions share.
struct Tool {
    config: LaneConfig,
    program: String,
    behaviour: &'static dyn crate::adapter_behaviour::ToolBehaviour,
    state_dir: Option<PathBuf>,
    wire: Arc<wire::Wire>,
    buffers: Arc<Mutex<HashMap<String, Collected>>>,
    modes: Arc<Mutex<HashMap<String, joy_chat::model::AgentMode>>>,
    meters: Arc<Mutex<HashMap<String, Meter>>>,
    live: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<TurnActivity>>>>,
    pulses: Arc<Mutex<HashMap<String, Arc<Liveness>>>>,
    present: Arc<Mutex<HashMap<String, (PresentPerson, String)>>>,
    /// chat id -> its session between two turns; a running turn holds its own.
    sessions: Mutex<HashMap<String, Session>>,
}

impl Tool {
    /// Why a lane ends itself on an agent that stays silent: the turns behind it
    /// move on instead of waiting for ever.
    fn went_silent(&self, liveness: &Liveness, cancel_unanswered: bool) -> String {
        let program = &self.program;
        if liveness.taken.elapsed() >= TURN_HARD_LIMIT {
            format!(
                "the turn ran past its limit of {} s (agent '{program}')",
                TURN_HARD_LIMIT.as_secs()
            )
        } else if cancel_unanswered {
            format!(
                "the agent did not answer the cancel within {} s (agent '{program}')",
                IDLE_CANCEL_GRACE.as_secs()
            )
        } else {
            format!(
                "the agent did not answer for {} s (agent '{program}')",
                liveness.silent_for().as_secs()
            )
        }
    }

    /// An error answer to a setup step.
    fn refused(&self, error: &agent_client_protocol::Error) -> Stopped {
        let reason = format!("{} (agent '{}')", wire::said(error), self.program);
        eprintln!("joyint: acp lane ended: {reason}");
        Stopped::Down(reason)
    }

    fn billed_cents(&self, sid: &str) -> u64 {
        lock(&self.meters)
            .get(sid)
            .and_then(|meter| meter.cents)
            .unwrap_or(0)
    }

    fn take_saved(&self, chat_id: &str) -> Option<StoredSession> {
        store::take(self.config.store.as_deref()?, chat_id)
    }

    fn save(&self, chat_id: &str, session: StoredSession) {
        if let Some(path) = &self.config.store {
            store::put(path, chat_id, session);
        }
    }

    fn keep(&self, offers: Offers, chat_id: &str, session: Session) {
        if let (Some(known), true) = (&session.known, offers.resume || offers.load) {
            self.save(
                chat_id,
                StoredSession {
                    session: session.id.0.to_string(),
                    known: known.clone(),
                    model: session.pinned.clone(),
                    cents: lock(&self.meters)
                        .get(session.id.0.as_ref())
                        .and_then(Meter::billed),
                },
            );
        }
        lock(&self.sessions).insert(chat_id.to_string(), session);
    }

    /// Nobody took the chat's last answer, so the chat does not hold it.
    fn forget_chat(&self, chat_id: &str) {
        self.take_saved(chat_id);
        let session = lock(&self.sessions).remove(chat_id);
        if let Some(session) = session {
            self.drop_session(&session.id);
        }
    }

    fn drop_session(&self, id: &SessionId) {
        let sid = id.0.as_ref();
        lock(&self.buffers).remove(sid);
        lock(&self.modes).remove(sid);
        lock(&self.meters).remove(sid);
        lock(&self.pulses).remove(sid);
    }

    /// The session of the turn's chat with the turn's model, and what it is
    /// told: the live one, else the saved one, else a fresh one. It is in no
    /// list until the turn has ended.
    async fn open_session(
        &self,
        connection: &ConnectionTo<Agent>,
        offers: Offers,
        turn: &TurnRequest,
        liveness: &Arc<Liveness>,
        idle: std::time::Duration,
    ) -> Result<(Session, String), Stopped> {
        let live = lock(&self.sessions).remove(&turn.chat_id);
        let saved = self.take_saved(&turn.chat_id);
        let mut opened = None;
        if let Some(session) = live {
            match session.next_prompt(turn) {
                Some(prompt) => opened = Some((session, prompt)),
                None => self.drop_session(&session.id),
            }
        } else if let Some(saved) = saved.filter(|_| turn.lines.is_some()) {
            opened = self
                .reopen(connection, offers, turn, saved, liveness, idle)
                .await?
                .and_then(|session| session.next_prompt(turn).map(|prompt| (session, prompt)));
        }
        let (mut session, prompt) = match opened {
            Some(opened) => opened,
            None => {
                let session = self.create(connection, liveness, idle).await?;
                // the chat history IS the resume, led once by the host's
                // preamble if it has one
                let full = match &turn.lines {
                    Some(lines) => lines.full(),
                    None => turn.prompt_full.clone(),
                };
                let first = match &self.config.fresh_preamble {
                    Some(preamble) => format!("{preamble}\n\n{full}"),
                    None => full,
                };
                (session, first)
            }
        };
        self.pin_model(connection, turn, &mut session, liveness, idle)
            .await?;
        Ok((session, prompt))
    }

    async fn create(
        &self,
        connection: &ConnectionTo<Agent>,
        liveness: &Liveness,
        idle: std::time::Duration,
    ) -> Result<Session, Stopped> {
        let created = while_heard(
            liveness,
            idle,
            connection
                .send_request(NewSessionRequest::new(self.config.cwd.clone()))
                .block_task(),
        )
        .await;
        match created {
            None => Err(Stopped::Down(self.went_silent(liveness, false))),
            // Not a broken lane: the agent wants its login first. The turn ends
            // without a reply and says so; the login happens outside this lane,
            // so the next turn starts a fresh one.
            Some(Err(e)) if wants_login(&e) => Err(Stopped::Login),
            Some(Err(e)) => Err(self.refused(&e)),
            Some(Ok(created)) => {
                lock(&self.meters).insert(created.session_id.0.to_string(), Meter::NEW);
                Ok(Session {
                    id: created.session_id,
                    modes: mode_ids(created.modes.as_ref()),
                    pinned: None,
                    model: None,
                    known: Some(BTreeSet::new()),
                    reopened: false,
                })
            }
        }
    }

    /// Bring a saved session back. None: the agent cannot, and the chat starts
    /// over.
    async fn reopen(
        &self,
        connection: &ConnectionTo<Agent>,
        offers: Offers,
        turn: &TurnRequest,
        saved: StoredSession,
        liveness: &Arc<Liveness>,
        idle: std::time::Duration,
    ) -> Result<Option<Session>, Stopped> {
        if saved.model.is_some() && turn.model.is_none() {
            return Ok(None);
        }
        let id = SessionId::new(saved.session.clone());
        let cwd = self.config.cwd.clone();
        // the agent may replay the session while it loads it
        lock(&self.pulses).insert(saved.session.clone(), liveness.clone());
        lock(&self.meters).insert(saved.session.clone(), Meter::reopened(saved.cents));
        let answered = if offers.resume {
            let request = ResumeSessionRequest::new(id.clone(), cwd);
            while_heard(
                liveness,
                idle,
                connection.send_request(request).block_task(),
            )
            .await
            .map(|answer| answer.map(|opened| (opened.modes, opened.config_options)))
        } else if offers.load {
            let request = LoadSessionRequest::new(id.clone(), cwd);
            while_heard(
                liveness,
                idle,
                connection.send_request(request).block_task(),
            )
            .await
            .map(|answer| answer.map(|opened| (opened.modes, opened.config_options)))
        } else {
            self.drop_session(&id);
            return Ok(None);
        };
        match answered {
            Some(Ok((modes, options))) => Ok(Some(Session {
                id,
                modes: mode_ids(modes.as_ref()),
                model: current_model(options.as_deref()).or_else(|| saved.model.clone()),
                pinned: saved.model,
                known: Some(saved.known),
                reopened: true,
            })),
            None => Err(Stopped::Down(self.went_silent(liveness, false))),
            Some(Err(e)) if wants_login(&e) => {
                self.save(&turn.chat_id, saved);
                Err(Stopped::Login)
            }
            Some(Err(e)) => {
                tracing::warn!(
                    chat = %turn.chat_id,
                    error = %wire::said(&e),
                    "the saved session did not load; the chat starts over with its whole text"
                );
                self.drop_session(&id);
                Ok(None)
            }
        }
    }

    /// The pinned model is SESSION config, set before the prompt: the spawn env
    /// only suggests a default and an agent with persisted chat state ignores
    /// it. A refused pin is an error the person must see, never a silently
    /// different model.
    async fn pin_model(
        &self,
        connection: &ConnectionTo<Agent>,
        turn: &TurnRequest,
        session: &mut Session,
        liveness: &Liveness,
        idle: std::time::Duration,
    ) -> Result<(), Stopped> {
        let Some(model) = &turn.model else {
            return Ok(());
        };
        if session.model.as_ref() != Some(model) {
            let request =
                SetSessionConfigOptionRequest::new(session.id.clone(), "model", model.as_str());
            match while_heard(
                liveness,
                idle,
                connection.send_request(request).block_task(),
            )
            .await
            {
                None => return Err(Stopped::Down(self.went_silent(liveness, false))),
                Some(Err(e)) => return Err(self.refused(&e)),
                Some(Ok(_)) => session.model = Some(model.clone()),
            }
        }
        session.pinned = Some(model.clone());
        Ok(())
    }

    /// Run one turn to its end. It shares the connection with the turns of other
    /// chats and waits for none of them.
    async fn turn(
        &self,
        connection: &ConnectionTo<Agent>,
        offers: Offers,
        turn: TurnRequest,
        liveness: Arc<Liveness>,
        idle: std::time::Duration,
    ) -> Ran {
        let wire_mark = self.wire.mark();
        let turn_started = std::time::Instant::now();
        let (mut session, prompt) = match self
            .open_session(connection, offers, &turn, &liveness, idle)
            .await
        {
            Ok(opened) => opened,
            Err(stopped) => return stopped.into(),
        };
        let session_id = session.id.clone();
        let sid_key = session_id.0.to_string();
        lock(&self.modes).insert(sid_key.clone(), turn.mode);
        // The turn's level reaches the tool itself: an agent that never
        // asks (Claude in plan mode) otherwise runs in the mode its
        // setup file says. Set on EVERY turn: the agent may leave a
        // mode on its own (plan mode ends itself), and a stale cache
        // would run it less restricted than the level.
        match crate::level_enforcement::pick_session_mode(
            session.modes.iter().map(String::as_str),
            turn.mode,
        ) {
            Some(mode_id) => {
                match while_heard(
                    &liveness,
                    idle,
                    connection
                        .send_request(SetSessionModeRequest::new(session_id.clone(), mode_id))
                        .block_task(),
                )
                .await
                {
                    None => {
                        return Stopped::Down(self.went_silent(&liveness, false)).into();
                    }
                    Some(Ok(_)) => tracing::info!(mode = mode_id, "session mode set for the turn"),
                    Some(Err(e)) => tracing::warn!(
                        mode = mode_id,
                        error = %e,
                        "the agent refused the session mode; permission answers govern"
                    ),
                }
            }
            None => tracing::info!(
                turn_mode = ?turn.mode,
                "the agent advertises no session mode for this level; permission answers govern"
            ),
        }
        // The live wire opens with the turn: the notification handler
        // queues into this turn's channel; THIS loop is the only
        // deliverer, in order, and drains before it responds.
        lock(&self.pulses).insert(sid_key.clone(), liveness.clone());
        liveness.touch();
        let (act_tx, mut act_rx) = mpsc::unbounded_channel::<TurnActivity>();
        {
            let mut wires = lock(&self.live);
            if turn.activity.is_some() {
                wires.insert(sid_key.clone(), act_tx.clone());
            } else {
                wires.remove(&sid_key);
            }
        }
        // the present person rides only a turn with a live wire: a
        // question nobody can see is never asked
        {
            let mut people = lock(&self.present);
            match (&turn.present, &turn.activity) {
                (Some(person), Some(_)) => {
                    people.insert(sid_key.clone(), (person.clone(), turn.turn_id.clone()));
                }
                _ => {
                    people.remove(&sid_key);
                }
            }
        }
        // the map holds the one live sender; removing it later
        // closes the wire and ends the drain
        drop(act_tx);
        let mut live_open = turn.activity.is_some();
        let before = lock(&self.buffers).insert(sid_key.clone(), Collected::default());
        lock(&self.meters)
            .entry(sid_key.clone())
            .or_default()
            .begin(before.as_ref(), session.reopened);
        // Per-message spend cap: drive the prompt while watching this
        // turn's spend (cumulative UsageUpdate minus the session's
        // prior total); above `max_price_cents` send `session/cancel`.
        // The agent stops the turn and the shared lane stays healthy.
        let cap_cents = turn.max_price_cents;
        if let Some(ready) = &turn.ready {
            ready();
        }
        let prompt_fut = connection
            .send_request(PromptRequest::new(
                session_id.clone(),
                vec![ContentBlock::Text(TextContent::new(prompt))],
            ))
            .block_task();
        tokio::pin!(prompt_fut);
        let mut capped = false;
        let mut idle_cancelled = false;
        // when the grace for the idle cancel runs out: set ONCE,
        // when the cancel goes out, so no other branch of the loop
        // can restart it
        let mut grace_ends: Option<tokio::time::Instant> = None;
        // A live view that did not take a delivery in time gets nothing
        // more, and the record ends as timed out unless an end is
        // named. In the prompt (one idle span per delivery) that counts
        // as silence and cancels the prompt; in the tail (one shared
        // span) nothing is left to cancel.
        let mut view_stuck = false;
        // None: the agent never answered the idle cancel within the
        // grace; the turn ends with what streamed and the lane dies
        let prompted = loop {
            let mut cancel_now = false;
            tokio::select! {
                r = &mut prompt_fut => break Some(r),
                _ = tokio::time::sleep_until(liveness.deadline(idle)), if !idle_cancelled => {
                    if liveness.expired(idle) {
                        tracing::warn!(
                            silent_s = liveness.silent_for().as_secs(),
                            total_s = liveness.taken.elapsed().as_secs(),
                            "acp chat turn idle; cancelling the agent's turn and keeping what streamed"
                        );
                        cancel_now = true;
                    }
                }
                _ = tokio::time::sleep_until(grace_ends.unwrap_or_else(tokio::time::Instant::now)),
                    if grace_ends.is_some() =>
                {
                    tracing::warn!("acp agent did not answer the idle cancel; ending the turn with what streamed");
                    break None;
                }
                queued = act_rx.recv(), if live_open => {
                    match queued {
                        Some(event) => {
                            if let Some(sink) = &turn.activity {
                                // a delivery gets the idle span like every
                                // other step, so it holds the loop (and
                                // the spend tick) at most that long
                                let delivery = sink.deliver(WireActivity::of(&turn.turn_id, &event));
                                if tokio::time::timeout_at(liveness.span_from_now(idle), delivery)
                                    .await
                                    .is_err()
                                {
                                    tracing::warn!(
                                        "the live view did not take the turn's activity; cancelling the turn"
                                    );
                                    view_stuck = true;
                                    live_open = false;
                                    cancel_now = true;
                                }
                            }
                        }
                        None => live_open = false,
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(250)),
                    if cap_cents > 0 && !capped =>
                {
                    let cur = lock(&self.buffers)
                        .get(&sid_key)
                        .and_then(|c| c.cost.as_ref().map(|x| x.amount))
                        .unwrap_or(0.0);
                    // same arithmetic as the billing below: rounded
                    // cumulative minus what earlier turns billed
                    let turn_cents = turn_cents(cur, self.billed_cents(&sid_key));
                    if turn_cents > cap_cents {
                        capped = true;
                        // best effort: a failed send just means we
                        // keep awaiting; the timeout bounds the turn
                        let _ = connection.send_notification(
                            CancelNotification::new(session_id.clone()),
                        );
                        liveness.cancelled.send_replace(true);
                    }
                }
            }
            if cancel_now && !idle_cancelled {
                idle_cancelled = true;
                grace_ends = Some(tokio::time::Instant::now() + IDLE_CANCEL_GRACE);
                let _ = connection.send_notification(CancelNotification::new(session_id.clone()));
                // a question still waiting for its person ends with
                // the turn
                liveness.cancelled.send_replace(true);
            }
        };
        // A capped turn is a DELIBERATE stop: the agent may answer the
        // cancel with Ok or a JSON-RPC error; both drain what streamed
        // and keep the lane. Only a non-capped error poisons the
        // connection.
        //
        // The wire closes with the turn: removing the sender ends the
        // queue, then DRAIN what streamed, so every event is delivered
        // before the result and nothing overtakes the reply. A view
        // that does not take the tail within its shared span gets
        // nothing more and the record ends as timed out unless an end
        // is named.
        lock(&self.live).remove(&sid_key);
        lock(&self.pulses).remove(&sid_key);
        // questions the prompt outlived end unanswered; their
        // waiters find this turn gone and record nothing
        let person = lock(&self.present).remove(&sid_key);
        if let Some((person, turn_id)) = person {
            person.gate.settle_turn(&turn_id);
        }
        // the tail (drain and plan) shares one idle span, cut at the
        // hard limit: a view that takes it all loses nothing, also
        // after an unanswered cancel; at the hard limit the tail may
        // not be delivered. A slow view cannot stretch the turn.
        let tail_until = liveness.span_from_now(idle);
        if let (Some(sink), false) = (&turn.activity, view_stuck) {
            while let Some(event) = act_rx.recv().await {
                let delivery = sink.deliver(WireActivity::of(&turn.turn_id, &event));
                if tokio::time::timeout_at(tail_until, delivery).await.is_err() {
                    tracing::warn!("the live view did not take the turn's activity");
                    view_stuck = true;
                    break;
                }
            }
        }
        // The agent refused the prompt until its login: a turn that
        // ended without a reply for a named cause, not a failure.
        let login_required =
            !capped && !idle_cancelled && matches!(&prompted, Some(Err(e)) if wants_login(e));
        let stop_ok = matches!(prompted, Some(Ok(_))) || capped || idle_cancelled || login_required;
        // The 250ms poll may cancel just as the agent finishes: only a
        // Cancelled stop (or a cancel answered with an error) really
        // cut the turn short; a whole reply gets no "stopped" notice.
        let truncated = match &prompted {
            Some(Ok(resp)) => resp.stop_reason == StopReason::Cancelled,
            Some(Err(_)) => capped || idle_cancelled,
            None => true,
        };
        // A turn the host had to end says so in its record, so a
        // reply-less message is a cut turn, never one that never
        // happened.
        //
        // an agent that never answered the cancel is stuck: end the
        // lane after answering; the next turn respawns and replays
        let unanswered = prompted.is_none();
        let ended = if login_required {
            Some(ENDED_AUTH_REQUIRED.to_string())
        } else if idle_cancelled && truncated {
            Some("idle-timeout".to_string())
        } else if capped && truncated {
            Some("capped".to_string())
        } else if view_stuck {
            // the live view missed events: the person must see it
            Some("idle-timeout".to_string())
        } else {
            None
        };
        let ended_shown = match (&ended, &prompted) {
            (Some(ended), _) => ended.clone(),
            (None, Some(Err(e))) => format!("error: {}", wire::said(e)),
            (None, None) => "no answer to the cancel".to_string(),
            (None, Some(Ok(_))) => "cancelled".to_string(),
        };
        let result = if stop_ok {
            let state = lock(&self.buffers).remove(&sid_key).unwrap_or_default();
            // Per-turn cost = the session's cumulative amount in
            // rounded cents minus what earlier turns billed, so
            // remainders carry forward. The amount is treated as
            // ~cents: a spend ceiling needs no FX precision.
            let (cost_cents, tokens) = lock(&self.meters)
                .entry(sid_key.clone())
                .or_default()
                .bill(&state);
            let mut state = state;
            state.ended = ended;
            // The tool's own plan hand-over and control tags in the
            // reply, normalised into the one record
            // (`crate::adapter_behaviour`). The plan goes onto the wire
            // as the turn's last event, so a live view shows it before
            // the reply lands.
            crate::adapter_behaviour::finish_turn(
                self.behaviour,
                &self.config.cwd,
                self.state_dir.as_deref(),
                &mut state,
            );
            if let (Some(sink), Some(plan), false) = (&turn.activity, &state.plan, view_stuck) {
                let delivery = sink.deliver(WireActivity::of(
                    &turn.turn_id,
                    &TurnActivity::Plan { text: plan.clone() },
                ));
                if tokio::time::timeout_at(tail_until, delivery).await.is_err() {
                    tracing::warn!("the live view did not take the turn's plan");
                    // a cause already named (capped, auth) stays
                    state
                        .ended
                        .get_or_insert_with(|| "idle-timeout".to_string());
                }
            }
            let mut output = state.into_outcome();
            output.cost_cents = cost_cents;
            output.tokens = (tokens > 0).then_some(tokens);
            output.capped = capped && truncated;
            Ok(output)
        } else {
            Err(anyhow::anyhow!(
                "acp prompt: {}",
                prompted
                    .as_ref()
                    .and_then(|r| r.as_ref().err())
                    .map(wire::said)
                    .unwrap_or_default()
            ))
        };
        let failed = result.is_err() || unanswered;
        // A turn that did not end with the agent's own answer says what
        // went over the wire until then: the silence alone explains
        // nothing.
        if failed || truncated {
            tracing::warn!(
                target: "joy_ai::acp_wire",
                chat = %turn.chat_id,
                turn = %turn.turn_id,
                ended = %ended_shown,
                seconds = turn_started.elapsed().as_secs(),
                wire = %self.wire.trail(wire_mark, turn_started),
                "acp turn ended without the agent's answer"
            );
        }
        let closing = if login_required {
            Some("an earlier turn on this lane needed a login and closed it".to_string())
        } else if let Err(e) = &result {
            Some(format!(
                "an earlier turn on this lane failed and closed it: {e}"
            ))
        } else if unanswered {
            // the running turn keeps what streamed; the turns
            // queued behind it learn why the lane ended
            Some(self.went_silent(&liveness, true))
        } else {
            None
        };
        // What the session knows is certain only when the agent ended the
        // prompt itself and keeps it: a refused prompt is none of its history.
        let in_session = matches!(
            &prompted,
            Some(Ok(resp)) if resp.stop_reason != StopReason::Refusal
        );
        session.reopened = false;
        session.known = match (&turn.lines, session.known.take()) {
            (Some(lines), Some(mut known)) if in_session => {
                known.extend(lines.lines.iter().map(|line| line.id.clone()));
                known.insert(turn.turn_id.clone());
                Some(known)
            }
            _ => None,
        };
        if closing.is_none() && (turn.lines.is_none() || session.known.is_some()) {
            self.keep(offers, &turn.chat_id, session);
        } else {
            self.drop_session(&session.id);
        }
        Ran {
            answer: Answer::Turn(result),
            closing,
        }
    }
}

fn mode_ids(modes: Option<&SessionModeState>) -> Vec<String> {
    modes
        .map(|state| {
            state
                .available_modes
                .iter()
                .map(|mode| mode.id.0.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn current_model(options: Option<&[SessionConfigOption]>) -> Option<String> {
    options?
        .iter()
        .find(|option| option.id.0.as_ref() == "model")
        .and_then(|option| match &option.kind {
            SessionConfigKind::Select(select) => Some(select.current_value.0.to_string()),
            _ => None,
        })
}

/// The lane body: one ACP connection, one session per chat, the turns of
/// different chats side by side. Ends when the turn channel closes or the
/// transport dies; the Err is the reason handed to the running and queued turns.
async fn run_lane(
    config: LaneConfig,
    rx: &mut mpsc::UnboundedReceiver<QueuedTurn>,
    answering: &mut Answering,
) -> Result<(), String> {
    let agent = match AcpAgent::from_str(&config.command) {
        Ok(agent) => agent,
        Err(e) => {
            let reason = format!("{e} (agent '{}')", agent_program(&config.command));
            eprintln!("joyint: acp lane refused: {reason}");
            return Err(reason);
        }
    };
    let agent = match &config.prepare {
        Some(hook) => hook(agent),
        None => agent,
    };
    // where this lane's tool keeps its state: the only place the host
    // reads a file the tool names (`crate::adapter_behaviour`)
    let state_dir = crate::adapters::by_adapter(&config.adapter)
        .and_then(|spec| spec.state_env)
        .and_then(|var| lane_state_dir(&agent, &config.adapter, var));
    // what goes over the wire, for the turn that ends without an answer
    let wire = Arc::new(wire::Wire::new());
    let agent = {
        let wire = wire.clone();
        agent.with_debug(move |line, direction| wire.record(line, direction))
    };
    let lane_wire = wire.clone();
    let lane_started = std::time::Instant::now();
    // per-SESSION turn buffers and modes: notifications and permission
    // requests carry the session id, so concurrent chats never mix
    let buffers: Arc<Mutex<HashMap<String, Collected>>> = Arc::default();
    let modes: Arc<Mutex<HashMap<String, joy_chat::model::AgentMode>>> = Arc::default();
    let meters: Arc<Mutex<HashMap<String, Meter>>> = Arc::default();
    let notify_meters = meters.clone();
    // per-SESSION live-activity wires: the running turn listens on the
    // receiving end and owns delivery order + drain; the notification handler
    // only queues.
    let live: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<TurnActivity>>>> = Arc::default();
    let notify_live = live.clone();
    let notes = buffers.clone();
    let perms = buffers.clone();
    let perm_modes = modes.clone();
    // per-SESSION pulse of the running turn: every notification and every
    // request from the agent touches it
    let pulses: Arc<Mutex<HashMap<String, Arc<Liveness>>>> = Arc::default();
    let notify_pulses = pulses.clone();
    let perm_pulses = pulses.clone();
    // per-SESSION present person of the running turn and that turn's id: set
    // only for a turn that also has a live wire, so a question is never asked
    // where nobody can see it
    let present: Arc<Mutex<HashMap<String, (PresentPerson, String)>>> = Arc::default();
    let perm_present = present.clone();
    let perm_live = live.clone();

    // The turn channel and the responders of the running turns belong to the
    // lane thread, not the connection: the connection drops its own before
    // returning its error, and the thread answers all with the reason once the
    // lane ended.
    let program = agent_program(&config.command);
    let program_shown = program.clone();
    let lane = Tool {
        // what THIS tool does differently from the protocol, normalised
        // once per turn when it ends (`crate::adapter_behaviour`)
        behaviour: crate::adapter_behaviour::behaviour_for(&config.adapter),
        config,
        program,
        state_dir,
        wire,
        buffers,
        modes,
        meters,
        live,
        pulses,
        present,
        sessions: Mutex::default(),
    };
    // the turn whose failure or login ended a lane that was up: the
    // turns still queued behind it get this as their reason
    let mut closed_by: Option<String> = None;
    let closed_by_turn = &mut closed_by;
    let connect = agent_client_protocol::Client
        .builder()
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                let sid = notification.session_id.0.to_string();
                if let Some(pulse) = notify_pulses
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&sid)
                {
                    pulse.touch();
                }
                if let SessionUpdate::UsageUpdate(usage) = &notification.update {
                    if let Some(meter) = lock(&notify_meters).get_mut(&sid) {
                        meter.start(usage.cost.as_ref(), usage.used);
                    }
                }
                let events = {
                    let mut map = notes.lock().unwrap_or_else(|e| e.into_inner());
                    let state = map.entry(sid.clone()).or_default();
                    collect_notification(state, notification.update)
                };
                for event in events {
                    queue_live(&notify_live, &sid, event);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, connection| {
                // THE shared permission policy: the mode was set per
                // SESSION before the prompt; the host's sandbox (container
                // mounts, reach) is the hard boundary, this is the belt.
                let sid = request.session_id.0.to_string();
                let pulse = perm_pulses
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&sid)
                    .cloned();
                if let Some(pulse) = &pulse {
                    pulse.touch();
                }
                let mode = perm_modes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&sid)
                    .copied()
                    .unwrap_or(joy_chat::model::AgentMode::Plan);
                let known: KnownCall = perms
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&sid)
                    .map(|c| c.known(request.tool_call.tool_call_id.0.as_ref()))
                    .unwrap_or_default();
                let answer = answer_chat_permission(mode, &request, &known);
                // A Deny is escalated to the present person when there is
                // something to allow and the turn runs here with a live wire
                // and a pulse. Otherwise the policy's answer stands (the
                // platform attaches no person, so it denies).
                let person = perm_present
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&sid)
                    .cloned();
                let wire_open = perm_live
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains_key(&sid);
                let askable = answer.decision == joy_chat::model::permission::Decision::Deny
                    && offers_allow(&request)
                    && wire_open;
                if let (true, Some((person, turn_id)), Some(pulse)) = (askable, person, pulse) {
                    let open = person.gate.open(&turn_id, &person.member);
                    let question = gate_question(open.id, &request, answer.title);
                    queue_live(&perm_live, &sid, TurnActivity::Gate(question.clone()));
                    tracing::info!(gate = open.id, mode = ?mode, "acp permission asked");
                    // The wait leaves the dispatch loop: a handler blocks
                    // every other message of the connection until it
                    // returns, the agent's notifications included.
                    let cancellation = responder.cancellation();
                    let records = perms.clone();
                    let wires = perm_live.clone();
                    let people = perm_present.clone();
                    connection.spawn(async move {
                        let mut open = open;
                        let mut cancelled = pulse.cancelled.subscribe();
                        let choice = tokio::select! {
                            // Err: the turn settled and dropped the question
                            answered = &mut open.rx => answered.ok(),
                            // the lane is cancelling the turn (idle, cap)
                            _ = async { let _ = cancelled.wait_for(|c| *c).await; } => None,
                            // the agent withdrew the request
                            _ = cancellation.cancelled() => None,
                        };
                        drop(open);
                        if choice.is_some() {
                            // the person's answer is activity of the turn
                            pulse.touch();
                        }
                        let settled = answer_from_person(&request, question.title.clone(), choice);
                        // Record and settle only while THIS turn still runs
                        // on the session: a question the prompt outlived
                        // must not land in a later turn's record.
                        let still_running = people
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&sid)
                            .is_some_and(|(_, running)| *running == turn_id);
                        if still_running {
                            if let Some(state) = records
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .get_mut(&sid)
                            {
                                state.record_permission(
                                    &question.call,
                                    settled.title.clone(),
                                    settled.answered,
                                );
                            }
                        }
                        tracing::info!(
                            title = %settled.title,
                            answered = settled.answered,
                            mode = ?mode,
                            asked = true,
                            "acp permission answered"
                        );
                        if still_running {
                            queue_live(
                                &wires,
                                &sid,
                                TurnActivity::Gate(crate::turn_engine::GateQuestion {
                                    answered: Some(settled.answered),
                                    ..question
                                }),
                            );
                        }
                        if let Err(e) = responder.respond(permission_response(settled.selected)) {
                            tracing::warn!(error = %e, "acp permission answer not delivered");
                        }
                        // never Err: a failed task shuts the whole
                        // connection down, and the agent may be gone already
                        Ok(())
                    })?;
                    return Ok(());
                }
                tracing::info!(
                    title = %answer.title,
                    answered = answer.answered,
                    mode = ?mode,
                    "acp permission answered"
                );
                {
                    let mut map = perms.lock().unwrap_or_else(|e| e.into_inner());
                    map.entry(sid).or_default().record_permission(
                        request.tool_call.tool_call_id.0.as_ref(),
                        answer.title.clone(),
                        answer.answered,
                    );
                }
                responder.respond(permission_response(answer.selected))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |connection: ConnectionTo<Agent>| {
            let mut offers: Option<Offers> = None;
            let mut running = Running::default();
            let mut taken: u64 = 0;
            let mut open = true;
            loop {
                let queued = tokio::select! {
                    biased;
                    (ended, ran) = running.next(), if !running.0.is_empty() => {
                        if let Some(reason) = ran.closing {
                            // closed before the answer: a turn that arrives now
                            // goes to a fresh lane instead of this dying queue
                            rx.close();
                            open = false;
                            while let Ok(queued) = rx.try_recv() {
                                let _ = queued.respond.send(Answer::LaneDown(reason.clone()));
                            }
                            closed_by_turn.get_or_insert(reason);
                        }
                        let answered = answering
                            .remove(&ended.id)
                            .is_some_and(|respond| respond.send(ran.answer).is_ok());
                        if let (false, Some(chat_id)) = (answered, &ended.counted) {
                            lane.forget_chat(chat_id);
                        }
                        continue;
                    }
                    queued = next_waited(rx), if open => queued,
                    else => break,
                };
                let Some(QueuedTurn {
                    request,
                    seat,
                    respond,
                    idle,
                }) = queued
                else {
                    open = false;
                    continue;
                };
                taken += 1;
                answering.insert(taken, respond);
                // the clock starts here, when the lane takes the turn
                let liveness = Arc::new(Liveness::new());
                let offered = match offers {
                    Some(offered) => offered,
                    // the first turn starts the tool for all that follow
                    None => {
                        let client = Implementation::new(
                            lane.config.client_name.clone(),
                            lane.config.client_version.clone(),
                        );
                        let init = while_heard(
                            &liveness,
                            idle,
                            connection
                                .send_request(
                                    InitializeRequest::new(ProtocolVersion::V1).client_info(client),
                                )
                                .block_task(),
                        )
                        .await;
                        let Some(init) = init else {
                            *closed_by_turn = Some(lane.went_silent(&liveness, false));
                            break;
                        };
                        let able = init?.agent_capabilities;
                        *offers.insert(Offers {
                            resume: able.session_capabilities.resume.is_some(),
                            load: able.load_session,
                        })
                    }
                };
                match request {
                    Some(turn) => running.0.push_back(RunningTurn {
                        id: taken,
                        counted: turn.lines.is_some().then(|| turn.chat_id.clone()),
                        _seat: seat,
                        work: Box::pin(lane.turn(&connection, offered, turn, liveness, idle)),
                    }),
                    None => {
                        if let Some(respond) = answering.remove(&taken) {
                            let _ = respond.send(Answer::Turn(Ok(TurnOutcome::default())));
                        }
                    }
                }
            }
            Ok(())
        })
        .await;
    // A lane that never came up, or died: NAME it. The child's own last words
    // went to stderr already; this line plus the returned reason is what turn()
    // and the person get.
    if let Err(e) = &connect {
        tracing::warn!(
            target: "joy_ai::acp_wire",
            wire = %lane_wire.trail(0, lane_started),
            error = %wire::said(e),
            "acp lane ended"
        );
    }
    if let Err(e) = connect {
        let reason = format!("{} (agent '{}')", wire::said(&e), program_shown);
        eprintln!("joyint: acp lane ended: {reason}");
        return Err(reason);
    }
    closed_by.map_or(Ok(()), Err)
}

/// The next queued turn somebody still waits for: a turn whose waiter has left
/// (its receiver dropped) is skipped, no prompt goes to the agent for it.
async fn next_waited(rx: &mut mpsc::UnboundedReceiver<QueuedTurn>) -> Option<QueuedTurn> {
    while let Some(queued) = rx.recv().await {
        if !queued.respond.is_closed() {
            return Some(queued);
        }
    }
    None
}

/// The one word of an agent command a failure may name: its program, never the
/// command (arguments and environment carry the provider key and the member's
/// session, and a failure reason travels to stderr, the logs and the chat).
/// Reads both forms `AcpAgent::from_str` takes: command line and JSON spec.
fn agent_program(command: &str) -> String {
    let command = command.trim();
    if command.starts_with('{') {
        return serde_json::from_str::<serde_json::Value>(command)
            .ok()
            .and_then(|spec| spec["command"].as_str().map(str::to_string))
            .unwrap_or_else(|| "?".into());
    }
    command
        .split_whitespace()
        // leading NAME=value pairs are environment, not the program
        .find(|token| !token.contains('='))
        .unwrap_or("?")
        .to_string()
}

pub struct RoundOutcome {
    pub outcome: TurnOutcome,
    /// A permission the policy may NOT grant (no allow option offered: the
    /// agent escalated a gate): routed to the OPERATOR instead of silently
    /// denied.
    pub question: Option<String>,
}

/// Run ONE round as a fresh ACP session (a job's `--rm` container or any
/// single-prompt use). The cumulative UsageUpdate IS the round total.
///
/// The round runs at `mode`, the job's level: the mode is set on the session
/// where the agent advertises one, and it answers the agent's permission
/// requests (`answer_job_permission`).
pub async fn single_round(
    config: &LaneConfig,
    model: Option<&str>,
    prompt: &str,
    mode: joy_chat::model::AgentMode,
    timeout: std::time::Duration,
) -> anyhow::Result<RoundOutcome> {
    match tokio::time::timeout(timeout, single_round_inner(config, model, prompt, mode)).await {
        Ok(result) => result,
        Err(_) => anyhow::bail!("acp round timed out after {}s", timeout.as_secs()),
    }
}

async fn single_round_inner(
    config: &LaneConfig,
    model: Option<&str>,
    prompt: &str,
    mode: joy_chat::model::AgentMode,
) -> anyhow::Result<RoundOutcome> {
    let agent =
        AcpAgent::from_str(&config.command).map_err(|e| anyhow::anyhow!("acp agent spawn: {e}"))?;
    let agent = match &config.prepare {
        Some(hook) => hook(agent),
        None => agent,
    };
    let state_dir = crate::adapters::by_adapter(&config.adapter)
        .and_then(|spec| spec.state_env)
        .and_then(|var| lane_state_dir(&agent, &config.adapter, var));
    let collected = Arc::new(Mutex::new(Collected::default()));
    let question = Arc::new(Mutex::new(None::<String>));
    let notes = collected.clone();
    let perms = collected.clone();
    let escalated = question.clone();
    let cwd = config.cwd.clone();
    let prompt = prompt.to_string();
    let pinned_model = model.map(str::to_string);
    let client = Implementation::new(config.client_name.clone(), config.client_version.clone());

    agent_client_protocol::Client
        .builder()
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                let mut state = notes.lock().unwrap_or_else(|e| e.into_inner());
                // nobody watches a round live: the events are dropped
                let _ = collect_notification(&mut state, notification.update);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _connection| {
                let known = perms
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .known(request.tool_call.tool_call_id.0.as_ref());
                let answer = answer_job_permission(mode, &request, &known);
                {
                    let mut state = perms.lock().unwrap_or_else(|e| e.into_inner());
                    state.record_permission(
                        request.tool_call.tool_call_id.0.as_ref(),
                        answer.title.clone(),
                        answer.answered,
                    );
                }
                if let Some(q) = answer.question {
                    *escalated.lock().unwrap_or_else(|e| e.into_inner()) = Some(q);
                }
                responder.respond(permission_response(answer.selected))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |connection: ConnectionTo<Agent>| async move {
            connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1).client_info(client))
                .block_task()
                .await?;
            let session = connection
                .send_request(NewSessionRequest::new(cwd))
                .block_task()
                .await?;
            // same rule as the chat lane: the pin is session config, and a
            // refused pin is a loud error
            if let Some(model) = &pinned_model {
                connection
                    .send_request(SetSessionConfigOptionRequest::new(
                        session.session_id.clone(),
                        "model",
                        model.as_str(),
                    ))
                    .block_task()
                    .await?;
            }
            // The job's level reaches the tool itself, as a turn's does: an
            // agent that never asks would otherwise run in whatever mode its
            // setup says.
            let offered: Vec<String> = session
                .modes
                .as_ref()
                .map(|state| {
                    state
                        .available_modes
                        .iter()
                        .map(|m| m.id.0.to_string())
                        .collect()
                })
                .unwrap_or_default();
            match crate::level_enforcement::pick_session_mode(
                offered.iter().map(String::as_str),
                mode,
            ) {
                Some(mode_id) => {
                    match connection
                        .send_request(SetSessionModeRequest::new(
                            session.session_id.clone(),
                            mode_id,
                        ))
                        .block_task()
                        .await
                    {
                        Ok(_) => tracing::info!(mode = mode_id, "session mode set for the round"),
                        Err(e) => tracing::warn!(
                            mode = mode_id,
                            error = %e,
                            "the agent refused the session mode; permission answers govern"
                        ),
                    }
                }
                None => tracing::info!(
                    round_mode = ?mode,
                    "the agent advertises no session mode for this level; permission answers govern"
                ),
            }
            connection
                .send_request(PromptRequest::new(
                    session.session_id.clone(),
                    vec![ContentBlock::Text(TextContent::new(prompt))],
                ))
                .block_task()
                .await?;
            Ok(())
        })
        .await
        // the agent's own words, not the library's wrapping (wire::said)
        .map_err(|e| anyhow::anyhow!("acp round: {}", wire::said(&e)))?;

    let mut state = std::mem::take(&mut *collected.lock().unwrap_or_else(|e| e.into_inner()));
    let question = question.lock().unwrap_or_else(|e| e.into_inner()).take();
    // the same per-tool normalisation as a chat turn gets
    crate::adapter_behaviour::finish_turn(
        crate::adapter_behaviour::behaviour_for(&config.adapter),
        &config.cwd,
        state_dir.as_deref(),
        &mut state,
    );
    // one fresh session: the cumulative usage IS the round total
    let cost_cents = state
        .cost
        .as_ref()
        .map(|c| (c.amount.max(0.0) * 100.0).round() as u64);
    let tokens = state.used;
    let mut outcome = state.into_outcome();
    outcome.cost_cents = cost_cents;
    outcome.tokens = (tokens > 0).then_some(tokens);
    Ok(RoundOutcome { outcome, question })
}

/// The models an agent advertises, as (value, label) pairs.
#[derive(Clone, Debug, Default)]
pub struct AgentModels {
    pub current: String,
    pub options: Vec<(String, String)>,
    /// The agent's self-reported version from the ACP initialize
    /// response (settings info line); empty = the tool sent none.
    pub agent_version: String,
}

/// List an agent's selectable models by opening a short ACP session and
/// reading the `model` select from the session's config_options. No
/// prompt, no cost. Empty options mean the agent advertises none.
pub async fn list_models(
    config: &LaneConfig,
    timeout: std::time::Duration,
) -> anyhow::Result<AgentModels> {
    match tokio::time::timeout(timeout, list_models_inner(config)).await {
        Ok(result) => result,
        Err(_) => anyhow::bail!("The agent did not answer within {} s.", timeout.as_secs()),
    }
}

/// How far the short session of [`list_models`] came: the sentence a person
/// reads is told apart by this, never by the cause's words (they differ by
/// system and by which end notices first: "exit status: 127", "Broken pipe",
/// "Incoming transport closed").
const NOT_STARTED: u8 = 0;
const ANSWERED: u8 = 1;

async fn list_models_inner(config: &LaneConfig) -> anyhow::Result<AgentModels> {
    let agent = AcpAgent::from_str(&config.command)
        .map_err(|e| anyhow::anyhow!("The agent's command cannot be run ({e})."))?;
    let agent = match &config.prepare {
        Some(hook) => hook(agent),
        None => agent,
    };
    let out: Arc<Mutex<AgentModels>> = Arc::default();
    let cap = out.clone();
    let reached = Arc::new(std::sync::atomic::AtomicU8::new(NOT_STARTED));
    let came = reached.clone();
    let cwd = config.cwd.clone();
    let client = Implementation::new(config.client_name.clone(), config.client_version.clone());
    agent_client_protocol::Client
        .builder()
        .on_receive_notification(
            async move |_n: SessionNotification, _cx| Ok(()),
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |_r: RequestPermissionRequest, responder, _c| {
                responder.respond(RequestPermissionResponse::new(
                    RequestPermissionOutcome::Cancelled,
                ))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, |connection: ConnectionTo<Agent>| async move {
            let init = connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1).client_info(client))
                .block_task()
                .await?;
            came.store(ANSWERED, std::sync::atomic::Ordering::SeqCst);
            if let Some(info) = init.agent_info {
                cap.lock().unwrap_or_else(|e| e.into_inner()).agent_version = info.version;
            }
            let session = connection
                .send_request(NewSessionRequest::new(cwd))
                .block_task()
                .await?;
            if let Some(opts) = session.config_options.as_ref() {
                for opt in opts.iter().filter(|o| o.id.0.as_ref() == "model") {
                    if let SessionConfigKind::Select(sel) = &opt.kind {
                        let mut m = cap.lock().unwrap_or_else(|e| e.into_inner());
                        m.current = sel.current_value.0.to_string();
                        match &sel.options {
                            SessionConfigSelectOptions::Ungrouped(v) => {
                                for o in v {
                                    m.options.push((o.value.0.to_string(), o.name.clone()));
                                }
                            }
                            SessionConfigSelectOptions::Grouped(groups) => {
                                for g in groups {
                                    for o in &g.options {
                                        m.options.push((o.value.0.to_string(), o.name.clone()));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(())
        })
        .await
        // One sentence for the person, by how far the session came, with the
        // agent's own words behind it (wire::said).
        .map_err(|e| {
            let cause = wire::said(&e);
            if reached.load(std::sync::atomic::Ordering::SeqCst) == NOT_STARTED {
                anyhow::anyhow!("The agent did not start ({cause}).")
            } else {
                anyhow::anyhow!("The agent ended before it named its models ({cause}).")
            }
        })?;
    let result = out.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(result)
}

#[cfg(test)]
mod lane_error_tests {
    use super::*;

    fn queued(chat: &str) -> (QueuedTurn, oneshot::Receiver<Answer>) {
        let (respond, rx) = oneshot::channel();
        let turn = QueuedTurn {
            seat: None,
            request: Some(TurnRequest {
                chat_id: chat.into(),
                turn_id: "t".into(),
                prompt_full: "hi".into(),
                prompt_delta: None,
                mode: joy_chat::model::AgentMode::Plan,
                max_price_cents: 0,
                activity: None,
                present: None,
                model: None,
                lines: None,
                ready: None,
            }),
            respond,
            idle: std::time::Duration::from_secs(20),
        };
        (turn, rx)
    }

    /// Waiting in the queue cannot count: the lane makes the Liveness only when
    /// it takes the turn.
    #[test]
    fn the_turn_clock_ends_at_the_idle_span_or_the_hard_limit() {
        let liveness = Liveness::new();
        assert!(liveness.expired(std::time::Duration::ZERO));
        assert!(!liveness.expired(std::time::Duration::from_secs(60)));
        assert_eq!(
            liveness.deadline(TURN_HARD_LIMIT * 2),
            tokio::time::Instant::from_std(liveness.taken + TURN_HARD_LIMIT)
        );
    }

    #[test]
    fn a_turn_nobody_waits_for_is_skipped() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let (left, left_rx) = queued("left");
            let (waited, _waited_rx) = queued("waited");
            assert!(tx.send(left).is_ok());
            assert!(tx.send(waited).is_ok());
            drop(left_rx);
            drop(tx);
            let next = next_waited(&mut rx).await.expect("the waited turn");
            assert_eq!(next.request.expect("a turn").chat_id, "waited");
            assert!(next_waited(&mut rx).await.is_none());
        });
    }

    /// an agent that wants its login is told apart by the protocol's code,
    /// never by the words of its message.
    #[test]
    fn an_auth_required_error_is_a_login_the_turn_names() {
        use agent_client_protocol::schema::v1::ErrorCode;
        let refused: agent_client_protocol::Error = ErrorCode::AuthRequired.into();
        assert!(wants_login(&refused));
        let broken: agent_client_protocol::Error = ErrorCode::InternalError.into();
        assert!(!wants_login(&broken));
        // the same words under another code are not a login
        let mut worded: agent_client_protocol::Error = ErrorCode::InternalError.into();
        worded.message = "Authentication required".to_string();
        assert!(!wants_login(&worded));

        let out = login_required_outcome();
        assert!(out.reply.is_empty());
        let details: serde_json::Value =
            serde_json::from_str(out.details.as_deref().expect("the record names the cause"))
                .expect("details are json");
        assert_eq!(details["ended"], ENDED_AUTH_REQUIRED);
    }

    #[test]
    fn a_lane_that_cannot_spawn_names_the_reason() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let lanes: LaneSet<u32> = LaneSet::default();
            let config = LaneConfig {
                command: "joyint-missing-binary-xyz".into(),
                adapter: String::new(),
                cwd: std::env::temp_dir(),
                client_name: "test".into(),
                client_version: "1".into(),
                fresh_preamble: None,
                prepare: None,
                store: None,
            };
            let request = TurnRequest {
                chat_id: "c1".into(),
                turn_id: "t1".into(),
                prompt_full: "hi".into(),
                prompt_delta: None,
                mode: joy_chat::model::AgentMode::Plan,
                max_price_cents: 0,
                activity: None,
                present: None,
                model: None,
                lines: None,
                ready: None,
            };
            let err = match lanes
                .turn(1, 0, &config, request, std::time::Duration::from_secs(20))
                .await
            {
                Err(e) => e,
                Ok(_) => panic!("a missing binary cannot make a lane"),
            };
            let msg = format!("{err}");
            assert!(msg.contains("could not be established"), "{msg}");
            assert!(
                msg.contains("joyint-missing-binary-xyz"),
                "the reason names the program: {msg}"
            );
        });
    }

    #[test]
    fn a_lane_reason_never_shows_up_on_another_key() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let lanes: LaneSet<u32> = LaneSet::default();
            let config = |program: &str| LaneConfig {
                command: program.into(),
                adapter: String::new(),
                cwd: std::env::temp_dir(),
                client_name: "test".into(),
                client_version: "1".into(),
                fresh_preamble: None,
                prepare: None,
                store: None,
            };
            let request = || TurnRequest {
                chat_id: "c1".into(),
                turn_id: "t1".into(),
                prompt_full: "hi".into(),
                prompt_delta: None,
                mode: joy_chat::model::AgentMode::Plan,
                max_price_cents: 0,
                activity: None,
                present: None,
                model: None,
                lines: None,
                ready: None,
            };
            let idle = std::time::Duration::from_secs(20);
            let said = |r: anyhow::Result<TurnOutcome>| match r {
                Err(e) => format!("{e}"),
                Ok(_) => panic!("a missing binary cannot make a lane"),
            };
            let (a, b) = (config("joyint-missing-a"), config("joyint-missing-b"));
            let (ra, rb) = tokio::join!(
                lanes.turn(1, 0, &a, request(), idle),
                lanes.turn(2, 0, &b, request(), idle),
            );
            let (ma, mb) = (said(ra), said(rb));
            assert!(
                ma.contains("joyint-missing-a") && !ma.contains("joyint-missing-b"),
                "{ma}"
            );
            assert!(
                mb.contains("joyint-missing-b") && !mb.contains("joyint-missing-a"),
                "{mb}"
            );
            let c = config("joyint-missing-c");
            let mc = said(lanes.turn(1, 1, &c, request(), idle).await);
            assert!(
                mc.contains("joyint-missing-c")
                    && !mc.contains("joyint-missing-a")
                    && !mc.contains("joyint-missing-b"),
                "{mc}"
            );
        });
    }

    #[test]
    fn a_model_list_that_cannot_load_says_why_in_plain_words() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let config = LaneConfig {
                // an agent program that is not there: the shell ends with 127,
                // as a container without the tool does
                command: "sh -c \"exit 127\"".into(),
                adapter: String::new(),
                cwd: std::env::temp_dir(),
                client_name: "test".into(),
                client_version: "1".into(),
                fresh_preamble: None,
                prepare: None,
                store: None,
            };
            let err = match list_models(&config, std::time::Duration::from_secs(20)).await {
                Err(e) => e,
                Ok(_) => panic!("an agent that ended answers with no models"),
            };
            let msg = format!("{err:#}");
            assert!(msg.starts_with("The agent did not start ("), "{msg}");
            assert!(msg.ends_with(")."), "{msg}");
            // The cause text is the transport's and the system's ("exit status:
            // 127", on Windows "exit code: 127"; "Broken pipe"; "Incoming
            // transport closed"), and which one wins is a race. None may arrive
            // as the library's wrapping.
            assert!(!msg.contains("spawned_at"), "the library's path: {msg}");
            assert!(!msg.contains('{'), "a JSON object: {msg}");
        });
    }

    /// Both forms of the command (the whole command carries the provider key
    /// and the member's session), a failure at each stage.
    #[test]
    fn a_lane_failure_names_the_cause_and_no_secret() {
        let line = "KEY_ENV=sk-line-secret joyint-missing-binary-xyz \
                    --env JOY_SESSION=line-session-secret acp";
        let spec = serde_json::json!({
            "name": "agent",
            "command": "joyint-missing-binary-xyz",
            "args": ["exec", "--env", "KEY_ENV", "acp"],
            "env": [{"name": "KEY_ENV", "value": "sk-spec-secret"}],
        })
        .to_string();
        // a command nobody can parse: the quote never closes
        let broken = "joyint-missing-binary-xyz --env 'KEY_ENV=sk-broken-secret";
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            for (key, command) in [(1u32, line), (2, spec.as_str()), (3, broken)] {
                let lanes: LaneSet<u32> = LaneSet::default();
                let config = LaneConfig {
                    command: command.into(),
                    adapter: String::new(),
                    cwd: std::env::temp_dir(),
                    client_name: "test".into(),
                    client_version: "1".into(),
                    fresh_preamble: None,
                    prepare: None,
                    store: None,
                };
                let request = TurnRequest {
                    chat_id: "c1".into(),
                    turn_id: "t1".into(),
                    prompt_full: "hi".into(),
                    prompt_delta: None,
                    mode: joy_chat::model::AgentMode::Plan,
                    max_price_cents: 0,
                    activity: None,
                    present: None,
                    model: None,
                    lines: None,
                    ready: None,
                };
                let err = match lanes
                    .turn(key, 0, &config, request, std::time::Duration::from_secs(20))
                    .await
                {
                    Err(e) => e,
                    Ok(_) => panic!("a missing binary cannot make a lane"),
                };
                let msg = format!("{err}");
                assert!(!msg.contains("secret"), "a secret in the reason: {msg}");
                assert!(!msg.contains("--env"), "the command in the reason: {msg}");
                // the cause leads, the program closes
                assert!(
                    msg.ends_with("(agent 'joyint-missing-binary-xyz')"),
                    "{msg}"
                );
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The baseline is what the running turn is billed and capped against.
    #[test]
    fn a_reopened_session_is_billed_from_where_it_stood() {
        let named = |amount: f64| Collected {
            cost: Some(Cost::new(amount, "USD")),
            ..Default::default()
        };
        // (billed when saved, named before the prompt, named in the turn,
        // baseline, billed for the turn)
        for (saved, before, first, baseline, billed) in [
            (Some(10), Some(0.12), 0.15, 12, 3),
            (Some(10), Some(0.0), 0.15, 0, 15),
            (Some(10), None, 0.15, 10, 5),
            (Some(10), None, 0.10, 10, 0),
            (Some(10), None, 0.05, 0, 5),
            (None, None, 0.15, 15, 0),
        ] {
            let mut meter = Meter::reopened(saved);
            let earlier = before.map(named);
            if let Some(earlier) = &earlier {
                meter.start(earlier.cost.as_ref(), 0);
            }
            meter.begin(earlier.as_ref(), true);
            let first = named(first);
            meter.start(first.cost.as_ref(), 0);
            assert_eq!(meter.cents, Some(baseline), "{saved:?} {before:?}");
            assert_eq!(meter.bill(&first).0, Some(billed));
        }
        // a turn without a cost leaves the decision to the next one
        let mut meter = Meter::reopened(Some(10));
        meter.begin(None, true);
        assert_eq!(meter.bill(&Collected::default()).0, None);
        assert_eq!(meter.billed(), Some(10));
        meter.start(named(0.15).cost.as_ref(), 0);
        assert_eq!(meter.cents, Some(10));
    }

    #[test]
    fn the_state_dir_is_what_the_spawn_descriptor_sets() {
        let docker = AcpAgent::from_str(
            "docker exec -i --env VIBE_HOME=/state/vibe/chat-1 --env X=y c vibe-acp",
        )
        .unwrap();
        assert_eq!(
            state_dir_of(&docker, "VIBE_HOME"),
            Some(PathBuf::from("/state/vibe/chat-1"))
        );
        let bare = AcpAgent::from_str("vibe-acp").unwrap();
        assert_eq!(state_dir_of(&bare, "VIBE_HOME"), None);
    }

    #[test]
    fn the_state_dir_is_found_in_a_command_in_json_form() {
        let spec = |args: serde_json::Value, env: serde_json::Value| {
            let spec = serde_json::json!({
                "name": "agent", "command": "docker", "args": args, "env": env,
            });
            AcpAgent::from_str(&spec.to_string()).unwrap()
        };
        let state = Some(PathBuf::from("/state/my tools/qwen"));
        let named = spec(
            serde_json::json!(["exec", "-i", "--env", "QWEN_HOME", "c", "qwen", "--acp"]),
            serde_json::json!([{ "name": "QWEN_HOME", "value": "/state/my tools/qwen" }]),
        );
        let given = spec(
            serde_json::json!([
                "exec",
                "--env",
                "QWEN_HOME=/state/my tools/qwen",
                "c",
                "qwen"
            ]),
            serde_json::json!([]),
        );
        let var = crate::adapters::by_adapter("qwen")
            .and_then(|tool| tool.state_env)
            .unwrap();
        assert_eq!(lane_state_dir(&named, "qwen", var), state);
        assert_eq!(lane_state_dir(&given, "qwen", var), state);
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_host_that_sets_no_state_dir_gets_the_tools_own_home() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().expect("tempdir");
        let dir = std::fs::canonicalize(home.path()).unwrap();
        let plans = dir.join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        let file = plans.join("1-slug.md");
        std::fs::write(&file, "# first").unwrap();
        // SAFETY: env mutation serialized via ENV_LOCK
        unsafe { std::env::set_var("VIBE_HOME", &dir) };
        let bare = AcpAgent::from_str("vibe-acp").unwrap();
        let state_dir = lane_state_dir(&bare, "vibe", "VIBE_HOME");
        // SAFETY: test cleanup
        unsafe { std::env::remove_var("VIBE_HOME") };
        assert_eq!(state_dir.as_deref(), Some(dir.as_path()));
        // a set value of the host still wins
        let docker =
            AcpAgent::from_str("docker exec -i --env VIBE_HOME=/state/v c vibe-acp").unwrap();
        assert_eq!(
            lane_state_dir(&docker, "vibe", "VIBE_HOME"),
            Some(PathBuf::from("/state/v"))
        );
        // a plan edited after the first write is read from that home
        std::fs::write(&file, "# edited").unwrap();
        let call = KnownCall {
            title: Some("Writing plan".into()),
            raw_input: Some(
                serde_json::json!({"file_path": file.to_string_lossy(), "content": "# first"}),
            ),
            kind: Some("edit".into()),
            content: vec![],
        };
        let mut state = Collected::default();
        state.tool_rows.insert("call-0".into(), 0);
        state
            .tools
            .push(crate::activity::ToolStep::new("Writing plan", "completed"));
        state.tool_calls.insert("call-0".into(), call);
        let facts = crate::adapter_behaviour::TurnFacts {
            cwd: &dir,
            state_dir: state_dir.as_deref(),
        };
        let plan = crate::adapter_behaviour::behaviour_for("vibe").plan(&facts, &state);
        assert_eq!(plan.as_deref(), Some("# edited"));
    }

    /// One notification, built from the wire shape an agent really sends. Going
    /// through JSON matters: the schema structs are non-exhaustive and a
    /// hand-built value could not carry the nulls.
    fn update(value: serde_json::Value) -> SessionUpdate {
        serde_json::from_value(value).expect("a valid ACP session update")
    }

    #[test]
    fn a_non_text_block_leaves_a_content_row_instead_of_vanishing() {
        // The FACT goes on record (details JSON) and on the live wire as a
        // turn-content event.
        let mut state = Collected::default();
        let events = collect_notification(
            &mut state,
            update(serde_json::json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {
                    "type": "image",
                    "mimeType": "image/png",
                    // 8 base64 chars ≈ 6 decoded bytes
                    "data": "aGFsbG8h",
                },
            })),
        );
        assert_eq!(state.contents.len(), 1);
        assert_eq!(state.contents[0].kind, "image");
        assert_eq!(state.contents[0].label, "image/png · 6 B");
        match &events[..] {
            [TurnActivity::Content { kind, label }] => {
                assert_eq!(kind, "image");
                assert_eq!(label, "image/png · 6 B");
            }
            other => panic!("expected one content event, got {other:?}"),
        }
        // the reply stays untouched; the record carries the block
        assert!(state.reply.is_empty());
        let details = state.into_outcome().details.expect("a details block");
        assert!(details.contains("\"contents\""), "{details}");
        assert!(details.contains("image/png · 6 B"), "{details}");
    }

    #[test]
    fn a_resource_link_names_itself_in_the_content_row() {
        let mut state = Collected::default();
        collect_notification(
            &mut state,
            update(serde_json::json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {
                    "type": "resource_link",
                    "name": "diagram.svg",
                    "uri": "file:///tmp/diagram.svg",
                    "mimeType": "image/svg+xml",
                    "size": 4200,
                },
            })),
        );
        assert_eq!(state.contents.len(), 1);
        assert_eq!(state.contents[0].kind, "link");
        assert_eq!(
            state.contents[0].label,
            "diagram.svg · file:///tmp/diagram.svg · image/svg+xml · 4 kB"
        );
    }

    #[test]
    fn one_call_stays_one_row_however_often_it_is_announced() {
        // vibe announces a bare "bash" and names the command in a SECOND
        // notification under the same id.
        let mut state = Collected::default();
        for title in ["bash", "bash: joy ls"] {
            collect_notification(
                &mut state,
                update(serde_json::json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "t1",
                    "title": title,
                    "kind": "execute",
                    "status": "pending",
                })),
            );
        }
        assert_eq!(state.tools.len(), 1);
        assert_eq!(state.tools[0].title, "bash: joy ls");
    }

    #[test]
    fn a_permission_answer_rides_on_its_call_and_orphans_keep_their_row() {
        let mut state = Collected::default();
        collect_notification(
            &mut state,
            update(serde_json::json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "t1",
                "title": "bash: joy ls",
                "kind": "execute",
                "status": "pending",
            })),
        );
        state.record_permission("t1", "bash: joy ls".into(), "allowed (joy)");
        assert_eq!(state.tools[0].answered.as_deref(), Some("allowed (joy)"));
        assert!(state.permissions.is_empty());
        // an answer with no call to sit on keeps its own row
        state.record_permission("never-announced", "mystery".into(), "denied");
        assert_eq!(state.permissions, vec![("mystery".into(), "denied".into())]);
    }

    #[test]
    fn the_usage_update_keeps_the_newest_cost_and_never_erases_it() {
        let mut state = Collected::default();
        collect_notification(
            &mut state,
            update(serde_json::json!({
                "sessionUpdate": "usage_update",
                "used": 100,
                "size": 128000,
                "cost": { "amount": 0.02, "currency": "USD" },
            })),
        );
        // a later update WITHOUT cost keeps the last-known amount
        collect_notification(
            &mut state,
            update(serde_json::json!({
                "sessionUpdate": "usage_update",
                "used": 250,
                "size": 128000,
            })),
        );
        assert_eq!(state.used, 250);
        assert_eq!(state.cost.as_ref().map(|c| c.amount), Some(0.02));
    }

    #[test]
    fn a_protocol_plan_update_replaces_the_last_and_rides_the_wire() {
        // Claude's bridge renders its todo list this way: the whole list every
        // time
        let mut state = Collected::default();
        let events = collect_notification(
            &mut state,
            update(serde_json::json!({
                "sessionUpdate": "plan",
                "entries": [
                    { "content": "read the backlog", "priority": "high", "status": "completed" },
                    { "content": "write tests", "priority": "medium", "status": "in_progress" },
                ],
            })),
        );
        assert_eq!(state.plan_entries.len(), 2);
        assert_eq!(state.plan_entries[1].status, "in_progress");
        match &events[..] {
            [TurnActivity::Plan { text }] => {
                assert_eq!(
                    text,
                    "- [x] read the backlog\n- [ ] write tests _(in progress)_"
                )
            }
            other => panic!("expected one plan event, got {other:?}"),
        }
        collect_notification(
            &mut state,
            update(serde_json::json!({
                "sessionUpdate": "plan",
                "entries": [{ "content": "ship", "priority": "low", "status": "pending" }],
            })),
        );
        assert_eq!(state.plan_entries.len(), 1);
        // the tool's content rides its call for the behaviours
        collect_notification(
            &mut state,
            update(serde_json::json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "t1",
                "title": "Approve Plan",
                "kind": "switch_mode",
                "status": "pending",
                "content": [{ "type": "content", "content": { "type": "text", "text": "## Plan" } }],
            })),
        );
        assert_eq!(state.known("t1").content, vec!["## Plan".to_string()]);
    }

    #[test]
    fn sub_cent_turns_accumulate_across_a_session() {
        // Rounding each turn's delta to whole cents would drop every remainder
        // (three 0.4-cent turns bill 0). Billing against the ROUNDED CUMULATIVE
        // carries remainders into the next turn.
        let mut billed = 0u64;
        for (cumulative, expect) in [
            (0.004, 0), // 0.4 cent: rounds to 0, remainder carries
            (0.008, 1), // 0.8 cent cumulative: rounds to 1, billed now
            (0.012, 0), // 1.2 cents cumulative: still 1 billed in total
        ] {
            let turn = turn_cents(cumulative, billed);
            assert_eq!(turn, expect, "cumulative {cumulative}");
            billed += turn;
        }
        assert_eq!(billed, 1, "true total 1.2 cents, billed 1");
        // whole-cent turns bill exactly
        assert_eq!(turn_cents(0.05, 1), 4);
        // a provider correcting its cumulative DOWN never underflows
        assert_eq!(turn_cents(0.0, 3), 0);
    }

    #[test]
    fn every_denial_word_counts_toward_denied() {
        // a refusal by the person, or no answer at all, is as much a refused
        // step as the policy's own deny
        let mut state = Collected::default();
        for (id, answered) in [
            ("t1", "denied"),
            ("t2", "denied (person)"),
            ("t3", "allowed (person)"),
        ] {
            collect_notification(
                &mut state,
                update(serde_json::json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": id,
                    "title": "bash",
                    "kind": "execute",
                    "status": "pending",
                })),
            );
            state.record_permission(id, "bash".into(), answered);
        }
        // an orphan answer counts too
        state.record_permission("never-announced", "mystery".into(), "denied (no answer)");
        assert_eq!(state.into_outcome().denied, 3);
    }

    fn permission_request(value: serde_json::Value) -> RequestPermissionRequest {
        serde_json::from_value(value).expect("a valid permission request")
    }

    fn kinds_request(kinds: &[&str]) -> RequestPermissionRequest {
        let options: Vec<_> = kinds
            .iter()
            .map(|k| serde_json::json!({ "optionId": k, "name": k, "kind": k }))
            .collect();
        permission_request(serde_json::json!({
            "sessionId": "s1",
            "toolCall": { "toolCallId": "t1", "kind": "execute" },
            "options": options,
        }))
    }

    fn selected_of(request: &RequestPermissionRequest) -> Option<String> {
        let known = KnownCall {
            title: None,
            raw_input: None,
            kind: None,
            content: vec![],
        };
        answer_chat_permission(joy_chat::model::AgentMode::Autonomous, request, &known)
            .selected
            .map(|o| o.0.to_string())
    }

    #[test]
    fn joy_allows_once_never_always() {
        // whatever the order, the pick is allow_once
        for order in [
            ["allow_always", "allow_once", "reject_once"],
            ["reject_once", "allow_always", "allow_once"],
            ["allow_once", "reject_once", "allow_always"],
        ] {
            assert_eq!(
                selected_of(&kinds_request(&order)).as_deref(),
                Some("allow_once")
            );
        }
        // no allow_once offered: never allow_always
        for order in [
            ["allow_always", "reject_once"],
            ["reject_once", "allow_always"],
        ] {
            assert_ne!(
                selected_of(&kinds_request(&order)).as_deref(),
                Some("allow_always")
            );
        }
        assert_eq!(selected_of(&kinds_request(&["allow_always"])), None);
    }

    #[test]
    fn a_kindless_permission_is_judged_on_the_announced_call() {
        // vibe's request carries only the id; the verdict must come from the
        // correlated notification's facts.
        let request = permission_request(serde_json::json!({
            "sessionId": "s1",
            "toolCall": { "toolCallId": "t1" },
            "options": [
                { "optionId": "y", "name": "allow", "kind": "allow_once" },
                { "optionId": "n", "name": "reject", "kind": "reject_once" },
            ],
        }));
        let known = KnownCall {
            title: Some("read file".into()),
            raw_input: None,
            kind: Some("read".into()),
            content: vec![],
        };
        // a plain READ is allowed even at the proposing level
        let answer = answer_chat_permission(joy_chat::model::AgentMode::Plan, &request, &known);
        assert_eq!(answer.answered, "allowed");
        assert_eq!(answer.selected.as_ref().map(|o| o.0.as_ref()), Some("y"));
        // without the recovered kind the same request is refused
        let blind = answer_chat_permission(
            joy_chat::model::AgentMode::Plan,
            &request,
            &KnownCall::default(),
        );
        assert_eq!(blind.answered, "denied");
        assert_eq!(blind.selected.as_ref().map(|o| o.0.as_ref()), Some("n"));
    }

    #[test]
    fn a_job_gate_without_an_allow_option_escalates_to_the_operator() {
        let request = permission_request(serde_json::json!({
            "sessionId": "s1",
            "toolCall": { "toolCallId": "t1", "title": "push to production" },
            "options": [
                { "optionId": "n", "name": "reject", "kind": "reject_once" },
            ],
        }));
        let answer = answer_job_permission(
            joy_chat::model::AgentMode::Autonomous,
            &request,
            &KnownCall::default(),
        );
        assert_eq!(answer.answered, "escalated to operator");
        assert!(answer.selected.is_none());
        assert_eq!(answer.question.as_deref(), Some("push to production"));
    }

    /// A job runs at its own level, and the level answers the agent's requests
    /// the way it answers a chat turn nobody attends.
    #[test]
    fn a_job_round_answers_at_the_level_of_the_job() {
        use joy_chat::model::AgentMode::{AcceptEdits, Autonomous, Plan};
        let call = |title: &str, kind: &str| {
            permission_request(serde_json::json!({
                "sessionId": "s1",
                "toolCall": { "toolCallId": "t2", "title": title, "kind": kind },
                "options": [
                    { "optionId": "y", "name": "allow", "kind": "allow_once" },
                    { "optionId": "n", "name": "reject", "kind": "reject_once" },
                ],
            }))
        };
        let none = KnownCall::default();
        let shell = call("bash: cargo test", "execute");
        let edit = call("edit src/lib.rs", "edit");
        // autonomous: the round just runs
        let ran = answer_job_permission(Autonomous, &shell, &none);
        assert_eq!(ran.answered, "allowed");
        assert!(ran.question.is_none());
        // confirmed: edits pass, a command is refused to the agent, and
        // the round goes on without a question to anybody
        assert_eq!(
            answer_job_permission(AcceptEdits, &edit, &none).answered,
            "allowed"
        );
        let refused = answer_job_permission(AcceptEdits, &shell, &none);
        assert_eq!(refused.answered, "denied");
        assert_eq!(refused.selected.as_ref().map(|o| o.0.as_ref()), Some("n"));
        assert!(refused.question.is_none());
        // proposing: no edit either, and joy itself always
        assert_eq!(answer_job_permission(Plan, &edit, &none).answered, "denied");
        let joy = call("joy comment IT-0001 \"done\"", "execute");
        assert_eq!(
            answer_job_permission(Plan, &joy, &none).answered,
            "allowed (joy)"
        );
    }
}
