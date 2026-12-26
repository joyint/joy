// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a tool does DIFFERENTLY from the protocol, and how the lane turns
//! it back into the one record (Horst 2026-09-10).
//!
//! The registry (`crate::adapters`) is data: one row per tool and no
//! behaviour. That held until the plan. A plan-mode turn's plan reaches
//! the room differently per tool, read from the sources:
//!
//! - vibe (mistral-vibe 2.19.1) writes the plan to a file under its home
//!   (`plans/<time>-<slug>.md`) through `write_file`/`edit` on an
//!   allowlist, so no permission request ever shows it, and sends no ACP
//!   plan update. Over ACP it has no exit_plan_mode; its reminder tells
//!   the model to present the plan in prose, which the model may or may
//!   not do (on integration it put the plan into its reasoning instead).
//!   Its replies may carry its own control tags (`<vibe_warning>`,
//!   `<vibe_stop_event>`, …), which its own TUI strips before showing.
//! - Claude (claude-agent-acp 0.76) hands the plan text over in the
//!   `ExitPlanMode` tool call: title "Approve Plan", kind `switch_mode`,
//!   the plan as the call's text content and under `plan` in its raw
//!   input. Its todo list is rendered as ACP `plan` updates.
//! - The protocol itself: `plan` updates carrying entries with a status.
//!
//! Only code per tool can normalise that; a table cannot read a file. So
//! there is ONE behaviour per tool, holding nothing but its deviations,
//! and the lane applies it once when a turn ends. Everything else stays
//! the shared lane, on both hosts, for every adapter.

use std::path::Path;

use crate::acp_lane::{Collected, KnownCall};

/// One entry of a protocol plan (ACP `plan` update). Status and priority
/// are the lowercase wire words (`pending`, `in_progress`, `completed`;
/// `high`, `medium`, `low`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanItem {
    pub content: String,
    pub status: String,
    pub priority: String,
}

/// What a behaviour may consult besides the collected turn.
pub struct TurnFacts<'a> {
    /// The session's working directory (the repo checkout).
    pub cwd: &'a Path,
    /// The tool's own state directory of this lane (what the lane's
    /// spawn descriptor sets in the adapter's `state_env`), when the
    /// host redirected it. A file the tool names is read only inside it.
    pub state_dir: Option<&'a Path>,
}

/// A tool's deviations from the protocol. Every method has the
/// protocol's own behaviour as its default; a tool overrides only what
/// it does differently.
pub trait ToolBehaviour: Send + Sync {
    /// The plan this turn produced, as Markdown, wherever the tool kept
    /// it. None when the turn produced none.
    fn plan(&self, facts: &TurnFacts, state: &Collected) -> Option<String> {
        let _ = facts;
        protocol_plan(state)
    }

    /// The reply as the tool means it to be read: its own control tags
    /// removed, nothing else touched.
    fn clean_reply(&self, reply: String) -> String {
        reply
    }
}

/// The behaviour for a registry adapter id. An unknown or empty id (the
/// platform's mock, a tool without deviations) gets the protocol's own.
pub fn behaviour_for(adapter: &str) -> &'static dyn ToolBehaviour {
    match adapter {
        "vibe" => &Vibe,
        "claude" => &Claude,
        _ => &Protocol,
    }
}

/// Apply the tool's behaviour to a turn that has ended: the plan in the
/// one shape, the reply as the tool means it. Called once per turn by
/// the lane, for chat turns and job rounds alike.
pub fn finish_turn(
    behaviour: &dyn ToolBehaviour,
    cwd: &Path,
    state_dir: Option<&Path>,
    state: &mut Collected,
) {
    let facts = TurnFacts { cwd, state_dir };
    state.plan = behaviour
        .plan(&facts, state)
        .filter(|plan| !plan.trim().is_empty());
    let reply = std::mem::take(&mut state.reply);
    state.reply = behaviour.clean_reply(reply);
}

/// The protocol's plan entries as one Markdown checklist: the shape the
/// record and the live wire carry, the same for every tool.
pub fn plan_entries_markdown(entries: &[PlanItem]) -> String {
    entries
        .iter()
        .map(|entry| {
            let (mark, suffix) = match entry.status.as_str() {
                "completed" => ("x", ""),
                "in_progress" | "inprogress" => (" ", " _(in progress)_"),
                _ => (" ", ""),
            };
            format!("- [{mark}] {}{suffix}", entry.content)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn protocol_plan(state: &Collected) -> Option<String> {
    (!state.plan_entries.is_empty()).then(|| plan_entries_markdown(&state.plan_entries))
}

/// The raw input of a call as an object. vibe sends its arguments as a
/// JSON STRING inside `rawInput` (`model_dump_json()`), Claude's bridge
/// as an object; both are the same facts.
fn input_object(call: &KnownCall) -> Option<serde_json::Value> {
    match call.raw_input.as_ref()? {
        serde_json::Value::String(text) => serde_json::from_str(text).ok(),
        other => Some(other.clone()),
    }
}

// ---------------------------------------------------------------------------
// The protocol: no deviations.
// ---------------------------------------------------------------------------

/// A tool that does what the protocol says and nothing else.
pub struct Protocol;

impl ToolBehaviour for Protocol {}

// ---------------------------------------------------------------------------
// Claude: the plan rides the ExitPlanMode call.
// ---------------------------------------------------------------------------

/// claude-agent-acp: the plan is the content of the "Approve Plan" call
/// (kind `switch_mode`), also under `plan` in its raw input. The todo
/// list arrives as protocol plan updates and is the fallback.
pub struct Claude;

impl ToolBehaviour for Claude {
    fn plan(&self, _facts: &TurnFacts, state: &Collected) -> Option<String> {
        // the last hand-over wins: a plan the model revised after a
        // refusal is the plan the person sees
        let handed_over = state
            .calls_in_order()
            .into_iter()
            .rev()
            .find_map(claude_plan_of);
        handed_over.or_else(|| protocol_plan(state))
    }
}

fn claude_plan_of(call: &KnownCall) -> Option<String> {
    if let Some(plan) = input_object(call)
        .as_ref()
        .and_then(|input| input.get("plan"))
        .and_then(|plan| plan.as_str())
        .filter(|plan| !plan.trim().is_empty())
    {
        return Some(plan.to_string());
    }
    if call.kind.as_deref() == Some("switch_mode") {
        return call
            .content
            .iter()
            .find(|text| !text.trim().is_empty())
            .cloned();
    }
    None
}

// ---------------------------------------------------------------------------
// vibe: the plan is a file, the reply may carry control tags.
// ---------------------------------------------------------------------------

/// mistral-vibe: the plan lives in `<VIBE_HOME>/plans/<time>-<slug>.md`,
/// written and edited through the tool calls the lane already records.
/// The file is the source of truth (edits change it in place); the host
/// reads it at the path the tool named, which resolves unchanged here
/// (the platform mounts the state dir path-identically, the desktop runs
/// the tool on its own disk). A file the host cannot read falls back to
/// the last whole write the tool made.
pub struct Vibe;

/// The tags vibe wraps its own messages in (`vibe/core/utils/tags.py`,
/// KNOWN_TAGS). Its TUI shows the text inside and drops the tags; the
/// room does the same.
const VIBE_TAGS: [&str; 4] = [
    "vibe_warning",
    "vibe_stop_event",
    "tool_error",
    "user_cancellation",
];

impl ToolBehaviour for Vibe {
    fn plan(&self, facts: &TurnFacts, state: &Collected) -> Option<String> {
        let mut path: Option<String> = None;
        let mut last_written: Option<String> = None;
        // only calls that were allowed and ran to the end: a refused or
        // failed write changed nothing, and its path is the agent's word
        for call in state.completed_calls_in_order() {
            let Some(input) = input_object(call) else {
                continue;
            };
            let Some(file) = input.get("file_path").and_then(|v| v.as_str()) else {
                continue;
            };
            if !is_plan_file(file) {
                continue;
            }
            path = Some(file.to_string());
            if let Some(content) = input.get("content").and_then(|v| v.as_str()) {
                last_written = Some(content.to_string());
            }
        }
        let path = path?;
        let read = facts
            .state_dir
            .and_then(|dir| read_inside(dir, Path::new(&path)));
        match read {
            Some(text) if !text.trim().is_empty() => Some(text),
            _ => last_written.filter(|text| !text.trim().is_empty()),
        }
    }

    fn clean_reply(&self, reply: String) -> String {
        strip_vibe_tags(&reply)
    }
}

/// A Markdown file directly inside a `plans` directory: vibe's plan
/// file, wherever its home is.
fn is_plan_file(file: &str) -> bool {
    let path = Path::new(file);
    let in_plans = path
        .parent()
        .and_then(|dir| dir.file_name())
        .is_some_and(|name| name == "plans");
    in_plans && path.extension().is_some_and(|ext| ext == "md")
}

/// The most a plan file may hold; a longer one is not a plan.
const PLAN_FILE_LIMIT: u64 = 1024 * 1024;

/// Read `file` as text only when it is a regular file that really lies
/// inside `dir`: it is opened once, without following a symlink as the
/// last component, and every decision is made on the OPENED handle (a
/// regular file, one name only, at most [`PLAN_FILE_LIMIT`] bytes, its
/// real path inside `dir`), so nothing can be swapped between the check
/// and the read. Anything else reads as nothing. The agent names the
/// path and may stay alive in the container, so the host never trusts it
/// to stay home.
///
/// `dir` must already be in its canonical form. The mount behind it is
/// the agent's to write (the whole chat-state or job workspace), so the
/// agent could replace the directory itself with a symlink, and
/// canonicalising it here would follow that link out. The host sets a
/// canonical path (the platform canonicalises its data directory at
/// start), so a `dir` that differs from its canonical form is refused.
fn read_inside(dir: &Path, file: &Path) -> Option<String> {
    use std::io::Read;
    let base = home_base(dir)?;
    let file = if file.is_absolute() {
        file.to_path_buf()
    } else {
        dir.join(file)
    };
    let handle = open_without_following(&file)?;
    let meta = handle.metadata().ok()?;
    if !meta.is_file() || meta.len() > PLAN_FILE_LIMIT || !has_one_name(&meta) {
        return None;
    }
    if !real_path_of(&handle, &file)?.starts_with(&base) {
        return None;
    }
    let mut text = String::new();
    handle
        .take(PLAN_FILE_LIMIT + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= PLAN_FILE_LIMIT).then_some(text)
}

/// The directory to compare real paths against, or nothing when `dir`
/// is not a plain directory of its own. Unix: `dir` must equal its
/// canonical form, then it is its own base.
#[cfg(unix)]
fn home_base(dir: &Path) -> Option<std::path::PathBuf> {
    (std::fs::canonicalize(dir).ok()?.as_path() == dir).then(|| dir.to_path_buf())
}

/// Windows canonicalises to a verbatim path (`\\?\C:\...`, long names)
/// that never equals the path as given, so the form cannot be compared.
/// Instead no component of `dir` below its root may be a link, and the
/// base is the canonical form, which the file's canonical path is then
/// compared with. `is_symlink` covers symlinks and junctions as std
/// reports them; it does not cover every other kind of reparse point
/// (for example a mounted volume folder or a cloud placeholder).
#[cfg(not(unix))]
fn home_base(dir: &Path) -> Option<std::path::PathBuf> {
    for part in dir.ancestors().filter(|a| a.file_name().is_some()) {
        if std::fs::symlink_metadata(part)
            .ok()?
            .file_type()
            .is_symlink()
        {
            return None;
        }
    }
    std::fs::canonicalize(dir).ok()
}

/// Open for reading; a symlink as the last component is refused by the
/// kernel (`O_NOFOLLOW`), and a FIFO does not block the open
/// (`O_NONBLOCK`).
#[cfg(unix)]
fn open_without_following(file: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)
        .ok()
}

/// Without `O_NOFOLLOW`: refuse a symlink before the open.
#[cfg(not(unix))]
fn open_without_following(file: &Path) -> Option<std::fs::File> {
    if std::fs::symlink_metadata(file)
        .ok()?
        .file_type()
        .is_symlink()
    {
        return None;
    }
    std::fs::File::open(file).ok()
}

/// A second name for the file (a hard link) could lead to a file of
/// another folder on the same mount.
#[cfg(unix)]
fn has_one_name(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() == 1
}

#[cfg(not(unix))]
fn has_one_name(_meta: &std::fs::Metadata) -> bool {
    true
}

/// The real path of an open file, asked of the handle and not of a name.
#[cfg(target_os = "linux")]
fn real_path_of(handle: &std::fs::File, _file: &Path) -> Option<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", handle.as_raw_fd())).ok()
}

#[cfg(target_os = "macos")]
fn real_path_of(handle: &std::fs::File, _file: &Path) -> Option<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let mut buf = [0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes a NUL-terminated path of at most PATH_MAX
    // bytes into the buffer, which is that long.
    let rc = unsafe { libc::fcntl(handle.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) };
    if rc == -1 {
        return None;
    }
    let len = buf.iter().position(|b| *b == 0)?;
    Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(
        &buf[..len],
    )))
}

/// Windows: std cannot ask a handle for its path, so the canonical form
/// of the name just opened (the last component already refused as a
/// link, the others resolved here) stands in for it.
#[cfg(windows)]
fn real_path_of(_handle: &std::fs::File, file: &Path) -> Option<std::path::PathBuf> {
    std::fs::canonicalize(file).ok()
}

/// No way to ask an open handle for its path here: refuse.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn real_path_of(_handle: &std::fs::File, _file: &Path) -> Option<std::path::PathBuf> {
    None
}

/// Drop vibe's tag markers, keep what they wrapped, exactly like
/// `TaggedText.from_string` in vibe's own TUI.
fn strip_vibe_tags(text: &str) -> String {
    let mut out = text.to_string();
    for tag in VIBE_TAGS {
        out = out
            .replace(&format!("<{tag}>"), "")
            .replace(&format!("</{tag}>"), "");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A collected turn with these calls announced in this order.
    fn turn_with(calls: Vec<KnownCall>) -> Collected {
        let mut state = Collected::default();
        for (at, call) in calls.into_iter().enumerate() {
            let id = format!("call-{at}");
            state.tool_rows.insert(id.clone(), at);
            state.tools.push(crate::activity::ToolStep::new(
                call.title.clone().unwrap_or_default(),
                "completed",
            ));
            state.tool_calls.insert(id, call);
        }
        state
    }

    fn entries() -> Vec<PlanItem> {
        vec![
            PlanItem {
                content: "read the backlog".into(),
                status: "completed".into(),
                priority: "high".into(),
            },
            PlanItem {
                content: "write the tests".into(),
                status: "in_progress".into(),
                priority: "medium".into(),
            },
            PlanItem {
                content: "ship".into(),
                status: "pending".into(),
                priority: "low".into(),
            },
        ]
    }

    #[test]
    fn the_protocol_plan_is_one_checklist() {
        assert_eq!(
            plan_entries_markdown(&entries()),
            "- [x] read the backlog\n- [ ] write the tests _(in progress)_\n- [ ] ship"
        );
        let empty = Collected::default();
        assert_eq!(
            Protocol.plan(
                &TurnFacts {
                    cwd: Path::new("."),
                    state_dir: None
                },
                &empty
            ),
            None
        );
        let state = Collected {
            plan_entries: entries(),
            ..Default::default()
        };
        assert!(Protocol
            .plan(
                &TurnFacts {
                    cwd: Path::new("."),
                    state_dir: None
                },
                &state
            )
            .is_some_and(|plan| plan.starts_with("- [x] read")));
    }

    #[test]
    fn claude_hands_the_plan_over_in_the_approve_plan_call() {
        // the bridge's shape (claude-agent-acp 0.76): title "Approve
        // Plan", kind switch_mode, the plan as text content and in the
        // raw input under `plan`
        let state = turn_with(vec![
            KnownCall {
                title: Some("Read a".into()),
                raw_input: Some(serde_json::json!({"file_path": "/repo/a"})),
                kind: Some("read".into()),
                content: vec![],
            },
            KnownCall {
                title: Some("Approve Plan".into()),
                raw_input: Some(serde_json::json!({"plan": "## Plan\n\n1. do a\n2. do b"})),
                kind: Some("switch_mode".into()),
                content: vec!["## Plan\n\n1. do a\n2. do b".into()],
            },
        ]);
        let plan = Claude.plan(
            &TurnFacts {
                cwd: Path::new("."),
                state_dir: None,
            },
            &state,
        );
        assert_eq!(plan.as_deref(), Some("## Plan\n\n1. do a\n2. do b"));
    }

    #[test]
    fn claude_takes_the_content_when_the_raw_input_carries_no_plan() {
        let state = turn_with(vec![KnownCall {
            title: Some("Approve Plan".into()),
            raw_input: None,
            kind: Some("switch_mode".into()),
            content: vec!["the plan text".into()],
        }]);
        let plan = Claude.plan(
            &TurnFacts {
                cwd: Path::new("."),
                state_dir: None,
            },
            &state,
        );
        assert_eq!(plan.as_deref(), Some("the plan text"));
    }

    #[test]
    fn claude_falls_back_to_its_todo_list() {
        let mut state = turn_with(vec![]);
        state.plan_entries = entries();
        let plan = Claude.plan(
            &TurnFacts {
                cwd: Path::new("."),
                state_dir: None,
            },
            &state,
        );
        assert!(plan.is_some_and(|p| p.contains("- [ ] ship")));
    }

    #[test]
    fn vibe_reads_the_plan_file_it_wrote_and_edited() {
        let temp = tempfile::tempdir().expect("tempdir");
        // the host hands over a canonical path; macOS' temp directory is
        // behind a link
        let home = std::fs::canonicalize(temp.path()).unwrap();
        let plans = home.join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        let file = plans.join("1788989551-keen-brave-grove.md");
        // the tool wrote, then edited in place: the FILE is the truth
        std::fs::write(&file, "# Plan\n\n- edited step").unwrap();
        let file = file.to_string_lossy().to_string();
        // vibe's rawInput is a JSON STRING (model_dump_json)
        let write = serde_json::json!({"file_path": file, "content": "# Plan\n\n- first draft"});
        let edit = serde_json::json!({"file_path": file, "old_string": "first draft", "new_string": "edited step"});
        let state = turn_with(vec![
            KnownCall {
                title: Some("Writing plan".into()),
                raw_input: Some(serde_json::Value::String(write.to_string())),
                kind: Some("edit".into()),
                content: vec![],
            },
            KnownCall {
                title: Some("Editing plan".into()),
                raw_input: Some(serde_json::Value::String(edit.to_string())),
                kind: Some("edit".into()),
                content: vec![],
            },
        ]);
        let plan = Vibe.plan(
            &TurnFacts {
                cwd: &home,
                state_dir: Some(&home),
            },
            &state,
        );
        assert_eq!(plan.as_deref(), Some("# Plan\n\n- edited step"));
    }

    #[test]
    fn vibe_falls_back_to_the_last_whole_write_when_the_file_is_out_of_reach() {
        let state = turn_with(vec![KnownCall {
            title: Some("Writing plan".into()),
            raw_input: Some(serde_json::json!({
                "file_path": "/nowhere/on/this/host/plans/x.md",
                "content": "# Plan\n\n- as written"
            })),
            kind: Some("edit".into()),
            content: vec![],
        }]);
        let plan = Vibe.plan(
            &TurnFacts {
                cwd: Path::new("."),
                state_dir: None,
            },
            &state,
        );
        assert_eq!(plan.as_deref(), Some("# Plan\n\n- as written"));
    }

    #[test]
    fn vibe_ignores_writes_outside_the_plans_dir() {
        let state = turn_with(vec![KnownCall {
            title: Some("Writing".into()),
            raw_input: Some(
                serde_json::json!({"file_path": "/repo/src/main.rs", "content": "fn main() {}"}),
            ),
            kind: Some("edit".into()),
            content: vec![],
        }]);
        assert_eq!(
            Vibe.plan(
                &TurnFacts {
                    cwd: Path::new("."),
                    state_dir: None
                },
                &state
            ),
            None
        );
        assert!(!is_plan_file("/home/x/.vibe/plans/notes.txt"));
        assert!(!is_plan_file("/home/x/.vibe/plans/deeper/plan.md"));
        assert!(is_plan_file("/home/x/.vibe/plans/1-slug.md"));
    }

    /// A turn in which vibe wrote `file` (completed) with `content`.
    fn vibe_wrote(file: &Path, content: &str) -> Collected {
        turn_with(vec![KnownCall {
            title: Some("Writing plan".into()),
            raw_input: Some(
                serde_json::json!({"file_path": file.to_string_lossy(), "content": content}),
            ),
            kind: Some("edit".into()),
            content: vec![],
        }])
    }

    #[cfg(unix)]
    #[test]
    fn vibe_never_reads_a_plan_that_is_a_symlink_to_another_file() {
        let home = tempfile::tempdir().expect("tempdir");
        let secret = tempfile::tempdir().expect("tempdir");
        let plans = home.path().join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        let target = secret.path().join("environ");
        std::fs::write(&target, "SECRET=1").unwrap();
        let link = plans.join("x.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let state = vibe_wrote(&link, "# Plan\n\n- as written");
        let facts = TurnFacts {
            cwd: home.path(),
            state_dir: Some(home.path()),
        };
        // the link is not followed: the last whole write stands
        assert_eq!(
            Vibe.plan(&facts, &state).as_deref(),
            Some("# Plan\n\n- as written")
        );
        // a folder that leads out is not followed either
        let outer = home.path().join("plans2");
        std::os::unix::fs::symlink(secret.path(), &outer).unwrap();
        std::fs::create_dir_all(secret.path().join("plans")).unwrap();
        std::fs::write(secret.path().join("plans/y.md"), "SECRET=2").unwrap();
        let state = vibe_wrote(&outer.join("plans/y.md"), "");
        assert_eq!(Vibe.plan(&facts, &state), None);
    }

    #[test]
    fn vibe_never_reads_a_plan_outside_its_state_dir() {
        let home = tempfile::tempdir().expect("tempdir");
        let other = tempfile::tempdir().expect("tempdir");
        let plans = other.path().join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        let file = plans.join("foreign.md");
        std::fs::write(&file, "# someone else's plan").unwrap();
        let state = vibe_wrote(&file, "");
        let facts = TurnFacts {
            cwd: home.path(),
            state_dir: Some(home.path()),
        };
        assert_eq!(Vibe.plan(&facts, &state), None);
        // a host that names no state directory reads no file at all
        let facts = TurnFacts {
            cwd: home.path(),
            state_dir: None,
        };
        assert_eq!(Vibe.plan(&facts, &state), None);
    }

    #[test]
    fn vibe_takes_a_plan_path_only_from_a_call_that_was_allowed_and_completed() {
        let temp = tempfile::tempdir().expect("tempdir");
        // the host hands over a canonical path; macOS' temp directory is
        // behind a link
        let home = std::fs::canonicalize(temp.path()).unwrap();
        let plans = home.join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        let file = plans.join("1-slug.md");
        std::fs::write(&file, "# on disk").unwrap();
        let facts = TurnFacts {
            cwd: &home,
            state_dir: Some(&home),
        };
        let mut state = vibe_wrote(&file, "");
        state.tools[0].status = "failed".into();
        assert_eq!(Vibe.plan(&facts, &state), None);
        let mut state = vibe_wrote(&file, "");
        state.tools[0].answered = Some("denied".into());
        assert_eq!(Vibe.plan(&facts, &state), None);
        let state = vibe_wrote(&file, "");
        assert_eq!(Vibe.plan(&facts, &state).as_deref(), Some("# on disk"));
    }

    #[cfg(unix)]
    #[test]
    fn a_plan_file_that_is_a_symlink_is_refused_by_the_open_itself() {
        let home = tempfile::tempdir().expect("tempdir");
        let dir = std::fs::canonicalize(home.path()).unwrap();
        let plans = dir.join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        // even a link to a file inside the directory: the open refuses it
        let real = plans.join("real.md");
        std::fs::write(&real, "# fine").unwrap();
        let link = plans.join("x.md");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(read_inside(&dir, &link), None);
        assert_eq!(read_inside(&dir, &real).as_deref(), Some("# fine"));
        // the link the agent swaps in for /proc/self/environ
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/proc/self/environ", &link).unwrap();
        assert_eq!(read_inside(&dir, &link), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_plan_file_with_a_second_name_is_refused() {
        let home = tempfile::tempdir().expect("tempdir");
        let dir = std::fs::canonicalize(home.path()).unwrap();
        let plans = dir.join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        let first = plans.join("a.md");
        std::fs::write(&first, "# shared").unwrap();
        assert_eq!(read_inside(&dir, &first).as_deref(), Some("# shared"));
        std::fs::hard_link(&first, plans.join("b.md")).unwrap();
        assert_eq!(read_inside(&dir, &first), None);
        assert_eq!(read_inside(&dir, &plans.join("b.md")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_state_directory_that_is_a_symlink_is_refused() {
        let outside = tempfile::tempdir().expect("tempdir");
        let outside_dir = std::fs::canonicalize(outside.path()).unwrap();
        std::fs::create_dir_all(outside_dir.join("plans")).unwrap();
        std::fs::write(outside_dir.join("plans/x.md"), "# elsewhere").unwrap();
        let host = tempfile::tempdir().expect("tempdir");
        let host_dir = std::fs::canonicalize(host.path()).unwrap();
        let swapped = host_dir.join("chat-1");
        std::os::unix::fs::symlink(&outside_dir, &swapped).unwrap();
        assert_eq!(read_inside(&swapped, &swapped.join("plans/x.md")), None);
        assert_eq!(
            read_inside(&outside_dir, &outside_dir.join("plans/x.md")).as_deref(),
            Some("# elsewhere")
        );
    }

    #[test]
    fn vibe_reads_no_plan_file_beyond_the_size_limit() {
        let home = tempfile::tempdir().expect("tempdir");
        let plans = home.path().join("plans");
        std::fs::create_dir_all(&plans).unwrap();
        let file = plans.join("big.md");
        std::fs::write(&file, vec![b'a'; PLAN_FILE_LIMIT as usize + 1]).unwrap();
        let facts = TurnFacts {
            cwd: home.path(),
            state_dir: Some(home.path()),
        };
        assert_eq!(Vibe.plan(&facts, &vibe_wrote(&file, "")), None);
    }

    #[test]
    fn vibe_control_tags_are_dropped_and_their_text_kept() {
        assert_eq!(
            strip_vibe_tags("<vibe_stop_event>Turn limit of 3 reached</vibe_stop_event>"),
            "Turn limit of 3 reached"
        );
        assert_eq!(
            strip_vibe_tags("plain <b>html</b> stays"),
            "plain <b>html</b> stays"
        );
    }

    #[test]
    fn finish_turn_normalises_plan_and_reply_in_place() {
        let mut state = turn_with(vec![]);
        state.plan_entries = entries();
        state.reply = "<vibe_warning>note</vibe_warning> done".into();
        finish_turn(&Vibe, Path::new("."), None, &mut state);
        assert_eq!(state.reply, "note done");
        // vibe wrote no plan file: nothing invented
        assert_eq!(state.plan, None);
        finish_turn(&Protocol, Path::new("."), None, &mut state);
        assert!(state.plan.is_some_and(|p| p.starts_with("- [x]")));
    }

    #[test]
    fn unknown_tools_get_the_protocol() {
        let state = Collected {
            plan_entries: entries(),
            ..Default::default()
        };
        let facts = TurnFacts {
            cwd: Path::new("."),
            state_dir: None,
        };
        assert!(behaviour_for("acp-mock").plan(&facts, &state).is_some());
        assert!(behaviour_for("").plan(&facts, &state).is_some());
    }
}
