// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The lane owns the clock of a turn (JOY-02ED-B4): from the moment it
//! takes a turn it measures the agent's silence across every step. A
//! setup step the agent leaves unanswered ends the lane and its agent,
//! and every turn waiting on it learns why instead of waiting for ever;
//! a prompt that stays silent is cancelled and keeps what streamed.
//!
//! The agent here is the shell script of the lane tests, told to leave
//! one method unanswered. The idle span is one second.

#![cfg(all(unix, feature = "acp"))]

use joy_ai::acp_lane::{LaneConfig, LaneSet, TurnRequest};
use std::path::Path;

const IDLE: std::time::Duration = std::time::Duration::from_secs(1);

/// The agent leaves `silent` unanswered on its first `silent_starts`
/// starts and answers normally after that.
fn config(dir: &Path, silent: &str, silent_starts: usize) -> LaneConfig {
    let agent = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/components/fake_agent.sh"
    );
    LaneConfig {
        command: format!(
            "FAKE_AGENT_SILENT={silent} FAKE_AGENT_SILENT_STARTS={silent_starts} \
             FAKE_AGENT_PIDS={} FAKE_AGENT_LOG={} sh {agent}",
            dir.join("pids").display(),
            dir.join("modes.log").display()
        ),
        adapter: "claude".into(),
        cwd: dir.to_path_buf(),
        client_name: "joy-test".into(),
        client_version: "1".into(),
        fresh_preamble: None,
        model: None,
        prepare: None,
    }
}

fn turn(chat: &str) -> TurnRequest {
    TurnRequest {
        chat_id: chat.into(),
        turn_id: format!("{chat}-1"),
        prompt_full: "hello".into(),
        prompt_delta: None,
        mode: joy_chat::model::AgentMode::Plan,
        max_price_cents: 0,
        activity: None,
        present: None,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn pids(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("pids"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// A process that is gone, or dead and not yet reaped.
fn ended(pid: &str) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => matches!(
            stat.rsplit(')')
                .next()
                .and_then(|rest| rest.split_whitespace().next()),
            Some("Z" | "X")
        ),
    }
}

/// The lane kills its agent before it answers; the kernel ends the
/// process right after. Given a moment for that, not a condition.
fn ends_soon(pid: &str) -> bool {
    (0..250).any(|_| {
        ended(pid) || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            false
        }
    })
}

/// Two turns, the second queued behind the first, on an agent that is
/// silent in `step` on its first two starts: both learn why, both agents
/// are gone, and the next turn on the same key runs on a fresh one.
fn a_silent_step_ends_the_lane(step: &str) {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), step, 2);
    runtime().block_on(async {
        let lanes: LaneSet<u32> = LaneSet::default();
        let (first, second) = tokio::join!(
            lanes.turn(1, 0, &config, turn("a"), IDLE),
            lanes.turn(1, 0, &config, turn("b"), IDLE),
        );
        for result in [first, second] {
            let msg = match result {
                Err(e) => format!("{e}"),
                Ok(_) => panic!("an agent silent in {step} answers no turn"),
            };
            assert_eq!(
                msg,
                "acp chat lane could not be established: the agent did not answer for 1 s (agent 'sh')"
            );
        }
        let started = pids(dir.path());
        assert_eq!(started.len(), 2, "one lane and its one respawn");
        for pid in &started {
            assert!(ends_soon(pid), "the agent {pid} of an ended lane is gone");
        }
        lanes
            .turn(1, 0, &config, turn("c"), IDLE)
            .await
            .expect("a later turn on the same key runs again");
    });
}

#[test]
fn a_silent_initialize_ends_the_lane_and_the_queue_moves_on() {
    a_silent_step_ends_the_lane("initialize");
}

#[test]
fn a_silent_session_new_ends_the_lane_and_the_queue_moves_on() {
    a_silent_step_ends_the_lane("session/new");
}

#[test]
fn a_silent_prompt_is_cancelled_and_keeps_what_streamed() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "session/prompt", 1);
    runtime().block_on(async {
        let lanes: LaneSet<u32> = LaneSet::default();
        let out = lanes
            .turn(1, 0, &config, turn("a"), IDLE)
            .await
            .expect("a cancelled turn returns what streamed");
        assert!(out.reply.contains("partial answer"), "{}", out.reply);
        let details: serde_json::Value =
            serde_json::from_str(out.details.as_deref().expect("the record names the cause"))
                .expect("details are json");
        assert_eq!(details["ended"], "idle-timeout");
    });
}

/// A live view whose delivery never finishes.
struct StuckSink;

impl joy_ai::turn_engine::TurnSink for StuckSink {
    fn deliver<'a>(
        &'a self,
        _activity: joy_ai::turn_engine::WireActivity,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(std::future::pending())
    }
}

/// A live view that does not take the turn's activity counts as
/// silence (JOY-02ED-B4): the turn keeps what the agent said, and its
/// record ends as timed out, which the person sees ("No answer:
/// timeout" without a reply, the stop reason beside one). The agent
/// itself answers normally here.
#[test]
fn a_stuck_live_view_ends_the_turn_as_timed_out() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "none", 0);
    runtime().block_on(async {
        let lanes: LaneSet<u32> = LaneSet::default();
        let mut request = turn("a");
        request.activity = Some(std::sync::Arc::new(StuckSink));
        let out = lanes
            .turn(1, 0, &config, request, IDLE)
            .await
            .expect("the turn returns what the agent said");
        assert!(out.reply.contains("full answer"), "{}", out.reply);
        let details: serde_json::Value =
            serde_json::from_str(out.details.as_deref().expect("the record names the cause"))
                .expect("details are json");
        assert_eq!(details["ended"], "idle-timeout");
    });
}
