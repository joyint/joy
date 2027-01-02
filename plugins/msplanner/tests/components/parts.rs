// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Large syncs, interruptions and throttling.

use std::time::Duration;

use msplanner::host::Error;

use crate::machine::Machine;
use crate::planner::throttled;

fn with_items(count: usize, request_ms: u64) -> Machine {
    let m = Machine {
        request_ms,
        ..Machine::new()
    };
    for number in 1..=count {
        m.add(
            &format!("TP-{number:04}-AA"),
            &format!("Item {number}"),
            "open",
        );
    }
    m
}

/// Wakes the plugin every second until nothing is under way, and answers how
/// often it worked.
fn wake_until_done(m: &Machine) -> usize {
    for round in 1..500 {
        m.call().wake().unwrap();
        m.pass(Duration::from_secs(1));
        if !m.local.borrow()["state"].contains(r#""round":{"#) {
            return round;
        }
    }
    panic!("the sync never ends");
}

#[test]
fn a_large_first_sync_runs_in_parts_and_makes_every_task_once() {
    let m = with_items(130, 300);
    let started = m.clock.get();
    m.call().wake().unwrap();
    assert!(
        m.clock.get() - started < 30_000,
        "a part has its time limit"
    );
    let first = m.planner.borrow().tasks.len();
    assert!(first > 0 && first < 130, "{first}");
    assert_eq!(m.shared.borrow().len(), first, "every task is stored");

    assert!(wake_until_done(&m) > 1);

    assert_eq!(m.planner.borrow().tasks.len(), 130);
    assert_eq!(
        m.planner
            .borrow()
            .asked("POST https://graph.microsoft.com/v1.0/planner/tasks"),
        130
    );
}

#[test]
fn a_part_goes_on_behind_the_last_pair() {
    let m = with_items(100, 10);
    m.sync();
    for number in 1..=100 {
        m.edit(&format!("TP-{number:04}-AA"), |item| {
            item.title.push_str(" again");
        });
    }
    let slow = Machine {
        request_ms: 1_000,
        ..m
    };
    slow.pass(Duration::from_secs(600));
    slow.planner.borrow_mut().requests.clear();
    assert!(wake_until_done(&slow) > 1);
    assert_eq!(slow.planner.borrow().changes.len(), 100);
    assert!(
        slow.planner.borrow().asked("$batch") <= 5 + 100 / 10,
        "finished pairs are not read again"
    );
    assert_eq!(slow.task("TP-0100-AA").title, "Item 100 again");
}

#[test]
fn a_change_behind_the_running_round_goes_out_after_it() {
    let m = with_items(60, 10);
    m.sync();
    let slow = Machine {
        request_ms: 2_000,
        ..m
    };
    slow.pass(Duration::from_secs(600));
    for number in 1..=60 {
        slow.edit(&format!("TP-{number:04}-AA"), |item| {
            item.priority = "high".into();
        });
    }
    slow.call().wake().unwrap();
    assert_eq!(slow.task("TP-0001-AA").priority, 3);
    assert_eq!(slow.task("TP-0060-AA").priority, 5);
    slow.edit("TP-0001-AA", |item| item.title = "Changed meanwhile".into());
    wake_until_done(&slow);
    slow.call().wake().unwrap();
    assert_eq!(slow.task("TP-0001-AA").title, "Changed meanwhile");
    assert_eq!(slow.task("TP-0060-AA").priority, 3);
}

#[test]
fn a_task_whose_link_got_lost_is_found_again() {
    let m = with_items(1, 10);
    m.sync();
    m.shared.borrow_mut().clear();
    m.edit("TP-0001-AA", |item| item.priority = "high".into());
    m.planner
        .borrow_mut()
        .tasks
        .values_mut()
        .for_each(|task| task.description.clear());
    m.sync();
    assert_eq!(m.planner.borrow().tasks.len(), 1);
    assert_eq!(m.items.borrow().len(), 1);
    assert_eq!(m.task("TP-0001-AA").priority, 3);
}

#[test]
fn a_description_written_halfway_is_not_taken_for_deleted() {
    let m = with_items(1, 10);
    m.edit("TP-0001-AA", |item| {
        item.description = Some("Careful.".into())
    });
    m.sync();
    let text = m.shared.borrow()["item/TP-0001-AA"].replace(r#""description":"Careful.","#, "");
    m.shared.borrow_mut().insert("item/TP-0001-AA".into(), text);
    m.planner
        .borrow_mut()
        .tasks
        .values_mut()
        .for_each(|task| task.description.clear());
    m.sync();
    assert_eq!(
        m.item("TP-0001-AA").description.as_deref(),
        Some("Careful.")
    );
    assert!(m.task("TP-0001-AA").description.starts_with("Careful."));
}

#[test]
fn a_persons_command_waits_when_microsoft_asks_for_it() {
    let m = with_items(3, 10);
    m.planner.borrow_mut().instead = vec![throttled(30), throttled(5)];
    let started = m.clock.get();
    m.sync();
    assert!(m.clock.get() - started >= 35_000);
    assert_eq!(m.planner.borrow().tasks.len(), 3);
}

#[test]
fn a_throttled_batch_is_asked_again_as_a_whole() {
    let m = with_items(3, 10);
    m.sync();
    m.planner.borrow_mut().throttled_in_batch = 2;
    let started = m.clock.get();
    m.sync();
    assert!(m.clock.get() - started >= 7_000);
    assert!(m
        .shared
        .borrow()
        .values()
        .all(|link| !link.contains("gone")));
}

#[test]
fn a_wait_beyond_the_time_of_a_command_ends_it_and_the_next_one_goes_on() {
    let m = with_items(3, 10);
    m.planner.borrow_mut().instead = vec![throttled(3_600)];
    let lines = m.sync();
    assert!(lines
        .last()
        .unwrap()
        .starts_with("Microsoft asks to wait until"));
    let asked = m.planner.borrow().requests.len();
    m.sync();
    assert_eq!(
        m.planner.borrow().requests.len(),
        asked,
        "nothing is asked before"
    );
    m.pass(Duration::from_secs(3_600));
    m.sync();
    assert_eq!(m.planner.borrow().tasks.len(), 3);
}

#[test]
fn a_stopped_command_keeps_what_is_done() {
    let m = with_items(3, 10);
    m.cancelled.set(true);
    let lines = m.sync();
    assert!(
        lines.last().unwrap().starts_with("Not finished yet"),
        "{lines:?}"
    );
    m.cancelled.set(false);
    m.sync();
    assert_eq!(m.planner.borrow().tasks.len(), 3);
}

#[test]
fn one_sync_at_a_time_runs_on_a_machine() {
    let m = with_items(1, 10);
    m.locked_elsewhere.set(true);
    assert!(matches!(
        m.call().run("sync", &[]),
        Err(Error::Unavailable(_))
    ));
    assert_eq!(m.call().wake(), Ok(()));
    assert!(m.planner.borrow().requests.is_empty());
}
