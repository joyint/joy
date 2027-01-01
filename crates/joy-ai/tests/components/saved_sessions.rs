// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! One running tool holds a session per chat, saves the sessions and brings
//! them back, and every message of a chat reaches its session exactly once.
//!
//! The agent is a shell script that writes down what each of its sessions was
//! told (`fake_sessions.sh`). A new `LaneSet` is a restarted host.

#![cfg(all(unix, feature = "acp"))]

use joy_ai::acp_lane::{read_store, LaneConfig, LaneSet, TurnRequest};
use joy_ai::turn_engine::TurnOutcome;
use joy_chat::model::AgentMode;
use joy_chat::turns::{PromptLine, PromptLines};
use std::path::PathBuf;
use std::time::Duration;

const IDLE: Duration = Duration::from_secs(20);

struct Agent {
    dir: tempfile::TempDir,
    offers: &'static str,
    /// Changes the spawn identity, as a new key does.
    key: u64,
}

impl Agent {
    fn new(offers: &'static str) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            offers,
            key: 0,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn store(&self) -> PathBuf {
        self.path("store.json")
    }

    fn config(&self) -> LaneConfig {
        let agent = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/components/fake_sessions.sh"
        );
        LaneConfig {
            command: format!(
                "FAKE_AGENT_DIR={} FAKE_AGENT_OFFERS={} sh {agent}",
                self.dir.path().display(),
                self.offers
            ),
            adapter: "claude".into(),
            cwd: self.dir.path().to_path_buf(),
            client_name: "joy-test".into(),
            client_version: "1".into(),
            fresh_preamble: None,
            prepare: None,
            store: Some(self.store()),
        }
    }

    /// Steer the agent's next request (`fake_sessions.sh`).
    fn steer(&self, what: &str) {
        std::fs::write(self.path(what), "").unwrap();
    }

    async fn turn(&self, lanes: &LaneSet<u32>, turn: TurnRequest) -> anyhow::Result<TurnOutcome> {
        lanes.turn(1, self.key, &self.config(), turn, IDLE).await
    }

    /// The requests so far as (process, method, session, value).
    fn log(&self) -> Vec<[String; 4]> {
        std::fs::read_to_string(self.path("log"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let mut words = line.split(' ').map(str::to_string);
                std::array::from_fn(|_| words.next().unwrap_or_default())
            })
            .collect()
    }

    fn processes(&self) -> usize {
        self.count("initialize")
    }

    fn count(&self, method: &str) -> usize {
        self.log().iter().filter(|asked| asked[1] == method).count()
    }

    fn values(&self, method: &str) -> Vec<String> {
        self.log()
            .into_iter()
            .filter(|asked| asked[1] == method)
            .map(|[_, _, _, value]| value)
            .collect()
    }

    /// The session of the newest prompt.
    fn session(&self) -> String {
        let log = self.log();
        let asked = log.iter().rfind(|asked| asked[1] == "session/prompt");
        asked.expect("a prompt")[2].clone()
    }

    /// The newest session was told each of `ids` exactly once, and nothing of
    /// `never`.
    fn knows(&self, ids: &[&str], never: &[&str]) {
        let told = std::fs::read_to_string(self.path("sessions").join(self.session())).unwrap();
        for id in ids {
            assert_eq!(told.matches(&said(id)).count(), 1, "{id} in {told}");
        }
        for id in never {
            assert_eq!(told.matches(&said(id)).count(), 0, "{id} in {told}");
        }
    }
}

fn said(id: &str) -> String {
    format!("<{id}>")
}

/// Turn `turn_id` of `chat`, which holds the messages `ids`.
fn turn(chat: &str, turn_id: &str, ids: &[&str]) -> TurnRequest {
    TurnRequest {
        chat_id: chat.into(),
        turn_id: turn_id.into(),
        prompt_full: "unused".into(),
        prompt_delta: Some("unused".into()),
        mode: AgentMode::Plan,
        max_price_cents: 0,
        activity: None,
        present: None,
        model: None,
        lines: Some(PromptLines {
            head: "the whole chat\n".into(),
            lines: ids
                .iter()
                .map(|id| PromptLine {
                    id: id.to_string(),
                    text: said(id),
                })
                .collect(),
            closing: "your turn\n".into(),
        }),
        ready: None,
    }
}

fn run(test: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(test);
}

fn ended(out: &TurnOutcome) -> String {
    let details = out.details.as_deref().unwrap_or("{}");
    let details: serde_json::Value = serde_json::from_str(details).unwrap();
    details["ended"].as_str().unwrap_or_default().to_string()
}

#[test]
fn two_chats_run_side_by_side_in_one_tool() {
    run(async {
        let agent = Agent::new("load");
        let lanes = LaneSet::default();
        // the first prompt is answered only after the other chat's
        agent.steer("hold");
        let (a, b) = tokio::join!(
            agent.turn(&lanes, turn("a", "a1", &["ma"])),
            agent.turn(&lanes, turn("b", "b1", &["mb"])),
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert!(a.reply.starts_with("answer of s-"), "{}", a.reply);
        assert!(b.reply.starts_with("answer of s-"), "{}", b.reply);
        assert_ne!(a.reply, b.reply, "one session per chat");
        assert_eq!((ended(&a), ended(&b)), (String::new(), String::new()));
        assert_eq!(agent.processes(), 1);
        agent
            .turn(&lanes, turn("a", "a2", &["ma", "a1", "ma2"]))
            .await
            .unwrap();
        agent.knows(&["ma", "ma2"], &["mb", "a1"]);
        assert_eq!(agent.processes(), 1);
        assert_eq!(agent.count("session/new"), 2);
    });
}

#[test]
fn two_turns_of_one_chat_run_one_after_the_other() {
    run(async {
        let agent = Agent::new("load");
        let lanes = LaneSet::default();
        let (first, second) = tokio::join!(
            agent.turn(&lanes, turn("a", "t1", &["m1"])),
            agent.turn(&lanes, turn("a", "t2", &["m1", "m2"])),
        );
        first.unwrap();
        second.unwrap();
        agent.knows(&["m1", "m2"], &[]);
        assert_eq!(agent.count("session/new"), 1);
    });
}

#[test]
fn a_session_comes_back_after_a_restart() {
    for offers in ["resume", "load"] {
        run(async {
            let agent = Agent::new(offers);
            let first = agent
                .turn(&LaneSet::default(), turn("a", "t1", &["m1"]))
                .await
                .unwrap();
            let out = agent
                .turn(&LaneSet::default(), turn("a", "t2", &["m1", "t1", "m2"]))
                .await
                .unwrap();
            assert_eq!(out.reply, first.reply, "{offers}: the same session");
            agent.knows(&["m1", "m2"], &["t1"]);
            assert_eq!(agent.processes(), 2);
            assert_eq!(agent.count("session/new"), 1);
            assert_eq!(agent.count(&format!("session/{offers}")), 1);
        });
    }
}

#[test]
fn a_tool_that_cannot_bring_a_session_back_gets_the_whole_chat() {
    run(async {
        let agent = Agent::new("none");
        agent
            .turn(&LaneSet::default(), turn("a", "t1", &["m1"]))
            .await
            .unwrap();
        assert!(!agent.store().exists());
        agent
            .turn(&LaneSet::default(), turn("a", "t2", &["m1", "t1", "m2"]))
            .await
            .unwrap();
        agent.knows(&["m1", "t1", "m2"], &[]);
        assert_eq!(agent.count("session/new"), 2);
    });
}

#[test]
fn a_failed_load_gives_the_tool_the_whole_chat() {
    for offers in ["resume", "load"] {
        run(async {
            let agent = Agent::new(offers);
            agent
                .turn(&LaneSet::default(), turn("a", "t1", &["m1"]))
                .await
                .unwrap();
            std::fs::remove_file(agent.path("sessions").join(agent.session())).unwrap();
            let lanes = LaneSet::default();
            let out = agent
                .turn(&lanes, turn("a", "t2", &["m1", "t1", "m2"]))
                .await
                .unwrap();
            assert!(out.reply.starts_with("answer of s-"), "{}", out.reply);
            assert_eq!(ended(&out), "");
            agent.knows(&["m1", "t1", "m2"], &[]);
            agent
                .turn(&lanes, turn("a", "t3", &["m1", "t1", "m2", "t2", "m3"]))
                .await
                .unwrap();
            agent.knows(&["m1", "t1", "m2", "m3"], &["t2"]);
        });
    }
}

#[test]
fn a_load_without_an_answer_gives_the_tool_the_whole_chat() {
    run(async {
        let agent = Agent::new("load");
        agent
            .turn(&LaneSet::default(), turn("a", "t1", &["m1"]))
            .await
            .unwrap();
        agent.steer("mute");
        LaneSet::default()
            .turn(
                1,
                0,
                &agent.config(),
                turn("a", "t2", &["m1", "t1", "m2"]),
                Duration::from_secs(1),
            )
            .await
            .unwrap();
        agent.knows(&["m1", "t1", "m2"], &[]);
    });
}

#[test]
fn a_login_request_keeps_the_saved_session() {
    run(async {
        let agent = Agent::new("load");
        agent
            .turn(&LaneSet::default(), turn("a", "t1", &["m1"]))
            .await
            .unwrap();
        agent.steer("login");
        let lanes = LaneSet::default();
        let asked = turn("a", "t2", &["m1", "t1", "m2"]);
        let out = agent.turn(&lanes, asked.clone()).await.unwrap();
        assert_eq!(ended(&out), "auth-required");
        assert_eq!(out.reply, "");
        agent.turn(&lanes, asked).await.unwrap();
        agent.knows(&["m1", "m2"], &["t1"]);
        assert_eq!(agent.count("session/new"), 1);
    });
}

#[test]
fn an_answer_to_somebody_else_is_delivered() {
    run(async {
        let agent = Agent::new("load");
        let lanes = LaneSet::default();
        agent.turn(&lanes, turn("a", "t1", &["m1"])).await.unwrap();
        // other1 was asked by another person and answered in their session
        let chat = ["m1", "t1", "ask1", "other1", "m2"];
        agent.turn(&lanes, turn("a", "t2", &chat)).await.unwrap();
        agent.knows(&["m1", "ask1", "other1", "m2"], &["t1"]);
        let chat = [
            "m1", "t1", "ask1", "other1", "m2", "t2", "ask2", "other2", "m3",
        ];
        agent
            .turn(&LaneSet::default(), turn("a", "t3", &chat))
            .await
            .unwrap();
        agent.knows(
            &["m1", "ask1", "other1", "m2", "ask2", "other2", "m3"],
            &["t1", "t2"],
        );
        assert_eq!(agent.count("session/new"), 1);
    });
}

#[test]
fn a_turn_that_broke_off_loses_and_repeats_nothing() {
    for (how, restarted) in [
        ("fail", false),
        ("fail", true),
        ("refuse", false),
        ("refuse", true),
    ] {
        run(async {
            let agent = Agent::new("load");
            let lanes = LaneSet::default();
            agent.turn(&lanes, turn("a", "t1", &["m1"])).await.unwrap();
            agent.steer(how);
            let out = agent
                .turn(&lanes, turn("a", "t2", &["m1", "t1", "m2"]))
                .await;
            assert_eq!(out.is_err(), how == "fail");
            let lanes = if restarted { LaneSet::default() } else { lanes };
            agent
                .turn(&lanes, turn("a", "t3", &["m1", "t1", "m2", "m3"]))
                .await
                .unwrap();
            agent.knows(&["m1", "t1", "m2", "m3"], &[]);
        });
    }
}

#[test]
fn a_host_that_stops_during_a_turn_loses_and_repeats_nothing() {
    run(async {
        let agent = Agent::new("load");
        let lanes = LaneSet::default();
        agent.turn(&lanes, turn("a", "t1", &["m1"])).await.unwrap();
        agent.steer("hold");
        let (prompted, reached) = tokio::sync::oneshot::channel();
        let prompted = std::sync::Mutex::new(Some(prompted));
        let mut stopped = turn("a", "t2", &["m1", "t1", "m2"]);
        stopped.ready = Some(std::sync::Arc::new(move || {
            let _ = prompted.lock().unwrap().take().unwrap().send(());
        }));
        tokio::select! {
            _ = agent.turn(&lanes, stopped) => panic!("the prompt is held"),
            _ = reached => {}
        }
        agent
            .turn(
                &LaneSet::default(),
                turn("a", "t3", &["m1", "t1", "m2", "m3"]),
            )
            .await
            .unwrap();
        agent.knows(&["m1", "t1", "m2", "m3"], &[]);
    });
}

#[test]
fn a_failed_turn_does_not_end_the_turn_of_another_chat() {
    run(async {
        let agent = Agent::new("load");
        let lanes = LaneSet::default();
        agent.turn(&lanes, turn("a", "a1", &["a"])).await.unwrap();
        agent.turn(&lanes, turn("b", "b1", &["b"])).await.unwrap();
        agent.steer("hold");
        let (prompted, reached) = tokio::sync::oneshot::channel();
        let prompted = std::sync::Mutex::new(Some(prompted));
        let mut held = turn("a", "a2", &["a", "a1", "a-next"]);
        held.ready = Some(std::sync::Arc::new(move || {
            let _ = prompted.lock().unwrap().take().unwrap().send(());
        }));
        let (held, _) = tokio::join!(agent.turn(&lanes, held), async {
            reached.await.unwrap();
            let taken = async {
                while agent.path("hold").exists() {
                    tokio::task::yield_now().await;
                }
            };
            tokio::time::timeout(IDLE, taken).await.unwrap();
            agent.steer("fail");
            let failed = agent
                .turn(&lanes, turn("b", "b2", &["b", "b1", "b-next"]))
                .await;
            assert!(failed.is_err());
        });
        let held = held.unwrap();
        assert!(held.reply.starts_with("answer of s-"), "{}", held.reply);
        assert_eq!(agent.count("session/prompt"), 4, "no prompt went out twice");
        assert_eq!(agent.processes(), 1);
    });
}

#[test]
fn another_model_or_level_needs_no_new_process() {
    run(async {
        let agent = Agent::new("load");
        let lanes = LaneSet::default();
        let asked = |turn_id: &str, model: Option<&str>, mode, ids: &[&str]| TurnRequest {
            model: model.map(str::to_string),
            mode,
            ..turn("a", turn_id, ids)
        };
        let plan = AgentMode::Plan;
        let edits = AgentMode::AcceptEdits;
        for asked in [
            asked("t1", Some("small"), plan, &["m1"]),
            asked("t2", Some("small"), edits, &["m1", "t1", "m2"]),
            asked("t3", Some("large"), plan, &["m1", "t1", "m2", "t2", "m3"]),
        ] {
            agent.turn(&lanes, asked).await.unwrap();
        }
        assert_eq!(
            agent.values("session/set_config_option"),
            ["small", "large"]
        );
        assert_eq!(
            agent.values("session/set_mode"),
            ["plan", "acceptEdits", "plan"]
        );
        agent.knows(&["m1", "m2", "m3"], &["t1", "t2"]);
        assert_eq!((agent.processes(), agent.count("session/new")), (1, 1));

        // the session keeps its model over a restart
        let chat = ["m1", "t1", "m2", "t2", "m3", "t3", "m4"];
        let lanes = LaneSet::default();
        agent
            .turn(&lanes, asked("t4", Some("large"), plan, &chat))
            .await
            .unwrap();
        assert_eq!(agent.values("session/set_config_option").len(), 2);
        assert_eq!((agent.processes(), agent.count("session/new")), (2, 1));

        // no model any more: a fresh session runs on the tool's own
        let chat = ["m1", "t1", "m2", "t2", "m3", "t3", "m4", "t4", "m5"];
        agent
            .turn(&lanes, asked("t5", None, plan, &chat))
            .await
            .unwrap();
        agent.knows(&chat, &[]);
        assert_eq!((agent.processes(), agent.count("session/new")), (2, 2));
    });
}

#[test]
fn another_key_starts_one_new_process_that_loads_the_session() {
    run(async {
        let mut agent = Agent::new("load");
        let lanes = LaneSet::default();
        agent.turn(&lanes, turn("a", "t1", &["m1"])).await.unwrap();
        agent.key = 1;
        agent
            .turn(&lanes, turn("a", "t2", &["m1", "t1", "m2"]))
            .await
            .unwrap();
        agent.knows(&["m1", "m2"], &["t1"]);
        assert_eq!((agent.processes(), agent.count("session/new")), (2, 1));
    });
}

/// Whether the tool names the earlier cost while it loads or only afterwards.
#[test]
fn the_cost_before_a_load_is_not_billed_again() {
    for late in [false, true] {
        run(async {
            let agent = Agent::new("load");
            let lanes = LaneSet::default();
            for (turn_id, ids) in [("t1", &["m1"][..]), ("t2", &["m1", "t1", "m2"])] {
                let out = agent.turn(&lanes, turn("a", turn_id, ids)).await.unwrap();
                assert_eq!(out.cost_cents, Some(5));
            }
            if late {
                agent.steer("late");
            }
            let lanes = LaneSet::default();
            let chat = ["m1", "t1", "m2", "t2", "m3", "t3", "m4"];
            for (turn_id, ids) in [("t3", &chat[..5]), ("t4", &chat[..])] {
                let out = agent.turn(&lanes, turn("a", turn_id, ids)).await.unwrap();
                assert_eq!(out.cost_cents, Some(5), "{turn_id}, late: {late}");
                assert_eq!(out.tokens, Some(5), "{turn_id}, late: {late}");
                assert!(!out.reply.contains("old"), "{}", out.reply);
            }
        });
    }
}

/// Two turns of five cents each, saved.
async fn two_turns(agent: &Agent) {
    let lanes = LaneSet::default();
    for (turn_id, ids) in [("t1", &["m1"][..]), ("t2", &["m1", "t1", "m2"])] {
        let out = agent.turn(&lanes, turn("a", turn_id, ids)).await.unwrap();
        assert_eq!(out.cost_cents, Some(5));
    }
    assert_eq!(read_store(&agent.store()).chats["a"].cents, Some(10));
}

const AFTER_TWO: [&str; 7] = ["m1", "t1", "m2", "t2", "m3", "t3", "m4"];

/// A tool that names no cost before the first answer, whether it counts on or
/// from zero.
#[test]
fn the_first_turn_after_a_restart_is_billed() {
    for (anew, billed) in [(false, 20), (true, 10)] {
        run(async {
            let agent = Agent::new("resume");
            two_turns(&agent).await;
            if anew {
                agent.steer("anew");
            }
            let lanes = LaneSet::default();
            for (turn_id, ids) in [("t3", &AFTER_TWO[..5]), ("t4", &AFTER_TWO[..])] {
                let out = agent.turn(&lanes, turn("a", turn_id, ids)).await.unwrap();
                assert_eq!(out.cost_cents, Some(5), "{turn_id}, anew: {anew}");
            }
            assert_eq!(read_store(&agent.store()).chats["a"].cents, Some(billed));
        });
    }
}

#[test]
fn a_session_saved_without_its_cost_starts_at_the_first_value() {
    run(async {
        let agent = Agent::new("resume");
        two_turns(&agent).await;
        let saved = std::fs::read_to_string(agent.store()).unwrap();
        let old = saved.replace(",\"cents\":10", "");
        assert_ne!(old, saved);
        std::fs::write(agent.store(), old).unwrap();
        let lanes = LaneSet::default();
        for (turn_id, ids, cents) in [("t3", &AFTER_TWO[..5], 0), ("t4", &AFTER_TWO[..], 5)] {
            let out = agent.turn(&lanes, turn("a", turn_id, ids)).await.unwrap();
            assert_eq!(out.cost_cents, Some(cents), "{turn_id}");
        }
        assert_eq!(agent.count("session/new"), 1);
    });
}

#[test]
fn the_spend_cap_holds_in_the_first_turn_after_a_restart() {
    for anew in [false, true] {
        run(async {
            let agent = Agent::new("resume");
            two_turns(&agent).await;
            if anew {
                agent.steer("anew");
                // more than the turn costs
                let saved = std::fs::read_to_string(agent.store()).unwrap();
                let dearer = saved.replace("\"cents\":10", "\"cents\":30");
                assert_ne!(dearer, saved);
                std::fs::write(agent.store(), dearer).unwrap();
            }
            agent.steer("spend");
            let capped = TurnRequest {
                max_price_cents: 15,
                ..turn("a", "t3", &AFTER_TWO[..5])
            };
            let out = agent.turn(&LaneSet::default(), capped).await.unwrap();
            assert!(out.capped, "anew: {anew}");
            assert_eq!(ended(&out), "capped");
            assert_eq!(out.cost_cents, Some(20), "anew: {anew}");
        });
    }
}

#[test]
fn a_store_nobody_can_read_never_stops_a_chat() {
    let whole = r#"{"version":1,"chats":{"a":{"session":"s-1-1","known":["m1"],"model":null}}}"#;
    let newer = whole.replace("\"version\":1", "\"version\":99");
    for content in ["", "no json", &whole[..40], &newer, r#"{"version":1}"#] {
        run(async {
            let agent = Agent::new("load");
            std::fs::write(agent.store(), content).unwrap();
            agent
                .turn(&LaneSet::default(), turn("a", "t1", &["m1"]))
                .await
                .unwrap();
            agent.knows(&["m1"], &[]);
            assert_eq!(agent.count("session/load"), 0);
            assert_eq!(
                read_store(&agent.store()).chats["a"].session,
                agent.session()
            );
        });
    }
}

#[test]
fn a_tool_started_ahead_takes_the_turn() {
    run(async {
        let agent = Agent::new("load");
        let lanes = LaneSet::default();
        lanes.warm(1, 0, &agent.config(), IDLE).await.unwrap();
        assert_eq!((agent.processes(), agent.count("session/new")), (1, 0));
        lanes.warm(1, 0, &agent.config(), IDLE).await.unwrap();
        agent.turn(&lanes, turn("a", "t1", &["m1"])).await.unwrap();
        assert_eq!((agent.processes(), agent.count("session/new")), (1, 1));
    });
}

#[test]
fn a_tool_that_cannot_start_ahead_says_why() {
    run(async {
        let mut config = Agent::new("load").config();
        config.command = "joyint-missing-binary-xyz".into();
        let err = LaneSet::default()
            .warm(1, 0, &config, IDLE)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("joyint-missing-binary-xyz"),
            "{err}"
        );
    });
}

#[test]
fn a_lane_without_a_store_saves_nothing() {
    run(async {
        let agent = Agent::new("load");
        for turn_id in ["t1", "t2"] {
            let config = LaneConfig {
                store: None,
                ..agent.config()
            };
            LaneSet::default()
                .turn(1, 0, &config, turn("a", turn_id, &["m1"]), IDLE)
                .await
                .unwrap();
        }
        assert!(!agent.store().exists());
        assert_eq!(agent.count("session/new"), 2);
        assert_eq!(agent.count("session/load"), 0);
    });
}
