// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The wake-up call, about once a second.

use std::time::Duration;

use msplanner::host::Error;

use crate::machine::Machine;
use crate::planner::{throttled, PLAN};

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);

/// A machine whose project and plan say the same, with nothing due.
fn at_rest() -> Machine {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.add("TP-0002-BB", "Paint the fence", "open");
    m.call().wake().unwrap();
    m.planner.borrow_mut().requests.clear();
    m.secrets_read.set(0);
    m
}

fn requests(m: &Machine) -> usize {
    m.planner.borrow().requests.len()
}

#[test]
fn nothing_due_ends_at_once() {
    let m = at_rest();
    for _ in 0..60 {
        m.pass(SECOND);
        m.call().wake().unwrap();
    }
    assert_eq!(requests(&m), 0);
    assert_eq!(m.secrets_read.get(), 0);
}

#[test]
fn a_change_in_joy_goes_out_at_once_and_asks_only_for_its_task() {
    let m = at_rest();
    m.edit("TP-0001-AA", |item| item.status = "in-progress".into());
    m.pass(SECOND);
    m.call().wake().unwrap();
    assert_eq!(m.task("TP-0001-AA").percent, 50);
    assert_eq!(m.planner.borrow().asked(&format!("{PLAN}/tasks")), 0);
    let asked = requests(&m);
    m.pass(SECOND);
    m.call().wake().unwrap();
    assert_eq!(requests(&m), asked);
}

#[test]
fn a_change_planner_does_not_care_about_asks_for_nothing() {
    let m = at_rest();
    m.touch();
    m.call().wake().unwrap();
    assert_eq!(requests(&m), 0);
}

#[test]
fn a_new_item_gets_its_task_at_once() {
    let m = at_rest();
    m.add("TP-0003-CC", "Mow the lawn", "new");
    m.call().wake().unwrap();
    assert_eq!(m.task("TP-0003-CC").title, "Mow the lawn");
}

#[test]
fn planner_is_asked_at_the_interval_a_person_set() {
    let m = at_rest();
    let task = m.task_id("TP-0001-AA");
    m.planner
        .borrow_mut()
        .edit(&task, |task| task.title = "Fix the front door".into());
    m.pass(MINUTE * 2);
    m.call().wake().unwrap();
    assert_eq!(m.item("TP-0001-AA").title, "Fix the door");
    m.settings
        .borrow_mut()
        .insert("interval".into(), "2".into());
    m.call().wake().unwrap();
    assert_eq!(m.item("TP-0001-AA").title, "Fix the front door");

    let asked = requests(&m);
    m.pass(SECOND);
    m.call().wake().unwrap();
    assert_eq!(requests(&m), asked, "its own change does not wake it again");
}

#[test]
fn without_a_plan_it_ends_with_what_is_missing() {
    let m = at_rest();
    m.settings.borrow_mut().remove("plan");
    assert!(matches!(m.call().wake(), Err(Error::Unavailable(_))));
    assert_eq!(requests(&m), 0);
    assert!(m.shown.borrow().is_empty());
}

#[test]
fn an_expired_sign_in_stays_said_without_asking_again() {
    let m = at_rest();
    m.secrets
        .borrow_mut()
        .remove(&("graph.microsoft.com".to_string(), "access".to_string()));
    m.planner.borrow_mut().refresh_refused = Some("invalid_grant");
    m.pass(MINUTE * 6);
    for _ in 0..30 {
        m.pass(SECOND);
        assert!(matches!(m.call().wake(), Err(Error::NeedsSignIn(_))));
    }
    assert_eq!(requests(&m), 1);
    m.pass(MINUTE * 6);
    assert!(m.call().wake().is_err());
    assert_eq!(requests(&m), 1, "Microsoft is not asked about it again");
    assert!(m.shown.borrow().is_empty());
}

#[test]
fn throttling_rests_quietly_and_the_round_goes_on() {
    let m = at_rest();
    m.pass(MINUTE * 6);
    m.planner.borrow_mut().instead = vec![throttled(20)];
    let started = m.clock.get();
    assert_eq!(m.call().wake(), Ok(()));
    assert!(m.clock.get() - started < 1_000, "a wake-up does not wait");
    let asked = requests(&m);
    m.pass(SECOND);
    assert_eq!(m.call().wake(), Ok(()));
    assert_eq!(requests(&m), asked);
    m.pass(SECOND * 20);
    assert_eq!(m.call().wake(), Ok(()));
    assert!(requests(&m) > asked);
}

#[test]
fn offline_is_tried_again_after_a_minute() {
    let m = at_rest();
    m.offline.set(true);
    m.pass(MINUTE * 6);
    assert!(matches!(m.call().wake(), Err(Error::Unreachable(_))));
    m.offline.set(false);
    assert!(m.call().wake().is_err(), "it rests");
    m.pass(MINUTE);
    assert_eq!(m.call().wake(), Ok(()));
}
