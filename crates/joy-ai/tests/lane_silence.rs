// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The lane owns the clock of a turn (JOY-02ED-B4): from the moment it
//! takes a turn it measures the agent's silence across every step. A
//! setup step the agent leaves unanswered ends the lane, and every turn
//! waiting on it learns why instead of waiting for ever; a prompt that
//! stays silent is cancelled and keeps what streamed.
//!
//! The agent here is the shell script of the lane tests, told to leave
//! one method unanswered. The idle span is one second.

#![cfg(all(unix, feature = "acp"))]

joy_test_env::isolate!();

use joy_ai::acp_lane::{LaneConfig, LaneSet, TurnRequest};

const IDLE: std::time::Duration = std::time::Duration::from_secs(1);

fn config(dir: &std::path::Path, silent: &str) -> LaneConfig {
    let agent = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_agent.sh");
    LaneConfig {
        command: format!(
            "FAKE_AGENT_SILENT={silent} FAKE_AGENT_LOG={} sh {agent}",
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

#[test]
fn a_silent_setup_step_ends_the_lane_and_the_queue_moves_on() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "session/new");
    runtime().block_on(async {
        let lanes: LaneSet<u32> = LaneSet::default();
        // the second turn waits in the queue behind the first
        let (first, second) = tokio::join!(
            lanes.turn(1, 0, &config, turn("a"), IDLE),
            lanes.turn(1, 0, &config, turn("b"), IDLE),
        );
        for result in [first, second] {
            let msg = match result {
                Err(e) => format!("{e}"),
                Ok(_) => panic!("an agent that never opens a session answers no turn"),
            };
            assert_eq!(
                msg,
                "acp chat lane could not be established: the agent did not answer for 1 s (agent 'sh')"
            );
        }
    });
}

#[test]
fn a_silent_prompt_is_cancelled_and_keeps_what_streamed() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "session/prompt");
    runtime().block_on(async {
        let lanes: LaneSet<u32> = LaneSet::default();
        let out = lanes
            .turn(1, 0, &config, turn("a"), IDLE)
            .await
            .expect("a cancelled turn returns what streamed");
        let details: serde_json::Value =
            serde_json::from_str(out.details.as_deref().expect("the record names the cause"))
                .expect("details are json");
        assert_eq!(details["ended"], "idle-timeout");
    });
}
