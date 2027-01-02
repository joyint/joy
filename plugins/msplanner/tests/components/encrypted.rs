// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Items that are encrypted after they were synced.

use std::time::Duration;

use crate::machine::{texts, Machine};

const MINUTE: Duration = Duration::from_secs(60);

/// A synced item with a secret, and another one that stays readable.
fn encrypted() -> Machine {
    let m = Machine::new();
    m.add("TP-0001-AA", "Buy the neighbour", "open");
    m.edit("TP-0001-AA", |item| {
        item.description = Some("For one million.".into());
    });
    m.add("TP-0002-BB", "Paint the fence", "open");
    m.sync();
    m.encrypt("TP-0001-AA");
    m.planner.borrow_mut().requests.clear();
    m
}

fn shared_text(m: &Machine) -> String {
    m.shared.borrow().values().cloned().collect()
}

fn status(m: &Machine) -> Vec<String> {
    texts(&m.call().run("status", &[]).unwrap())
}

#[test]
fn its_text_leaves_the_shared_data_without_asking_planner() {
    let m = encrypted();
    m.call().wake().unwrap();
    let text = shared_text(&m);
    assert!(
        !text.contains("neighbour") && !text.contains("million"),
        "{text}"
    );
    assert!(text.contains("Paint the fence"));
    assert!(m.planner.borrow().requests.is_empty());
}

#[test]
fn its_text_leaves_the_shared_data_when_nobody_is_signed_in() {
    let m = encrypted();
    m.secrets.borrow_mut().clear();
    m.pass(MINUTE * 6);
    assert!(m.call().wake().is_err());
    assert!(!shared_text(&m).contains("neighbour"));
}

#[test]
fn its_task_stays_as_it_is_whatever_happens_to_it() {
    let m = encrypted();
    let before = m.task("TP-0001-AA");
    m.sync();
    assert!(!m.link("TP-0001-AA").unwrap().gone);
    let after = m.task("TP-0001-AA");
    assert_eq!(
        (
            &before.title,
            &before.description,
            before.etag,
            before.details_etag
        ),
        (
            &after.title,
            &after.description,
            after.etag,
            after.details_etag
        )
    );

    let task = m.task_id("TP-0001-AA");
    m.planner.borrow_mut().edit(&task, |task| {
        task.percent = 100;
        task.description.clear();
    });
    m.sync();
    assert_eq!(m.planner.borrow().tasks.len(), 2);
    assert_eq!(m.items.borrow().len(), 1, "it is not made an item again");
    assert!(m.planner.borrow().changes.is_empty());
}

#[test]
fn the_status_counts_them_until_their_task_is_deleted() {
    let m = encrypted();
    let line = "Encrypted items with a task: 1, not synced any more; \
                their earlier text is still in Planner";
    assert!(
        status(&m).iter().any(|said| said == line),
        "{:?}",
        status(&m)
    );
    let task = m.task_id("TP-0001-AA");
    m.planner.borrow_mut().tasks.remove(&task);
    m.sync();
    assert!(!status(&m).iter().any(|said| said.starts_with("Encrypted")));
    assert_eq!(m.planner.borrow().tasks.len(), 1);
}

#[test]
fn a_deleted_item_is_not_counted() {
    let m = encrypted();
    m.encrypted.borrow_mut().clear();
    m.touch();
    m.sync();
    assert!(!status(&m).iter().any(|said| said.starts_with("Encrypted")));
}

#[test]
fn decrypted_again_its_text_in_joy_counts_and_other_changes_merge() {
    let m = encrypted();
    m.sync();
    let task = m.task_id("TP-0001-AA");
    m.planner.borrow_mut().edit(&task, |task| {
        task.title = "Typed in Planner".into();
        task.priority = 1;
    });
    m.decrypt("TP-0001-AA");
    m.edit("TP-0001-AA", |item| {
        item.title = "Buy the garden".into();
        item.status = "in-progress".into();
    });
    m.sync();
    let item = m.item("TP-0001-AA");
    assert_eq!(
        (item.title.as_str(), item.priority.as_str()),
        ("Buy the garden", "critical")
    );
    let task = m.task("TP-0001-AA");
    assert_eq!((task.title.as_str(), task.percent), ("Buy the garden", 50));
    assert!(task.description.starts_with("For one million."));
    let link = m.link("TP-0001-AA").unwrap();
    assert_eq!(
        (link.encrypted, link.agreed.title.as_str()),
        (false, "Buy the garden")
    );
}

#[test]
fn decrypted_after_its_task_was_deleted_it_waits_for_the_next_change() {
    let m = encrypted();
    let task = m.task_id("TP-0001-AA");
    m.planner.borrow_mut().tasks.remove(&task);
    m.sync();
    m.decrypt("TP-0001-AA");
    m.sync();
    assert_eq!(m.planner.borrow().tasks.len(), 1);
    m.edit("TP-0001-AA", |item| item.title = "Buy the garden".into());
    m.sync();
    assert_eq!(m.task("TP-0001-AA").title, "Buy the garden");
}

#[test]
fn a_task_shared_with_a_readable_item_stays_with_the_encrypted_one() {
    let m = encrypted();
    let own = m.task_id("TP-0002-BB");
    let link = m.shared.borrow()["item/TP-0001-AA"].clone();
    let text = m.task("TP-0001-AA").description;
    m.shared.borrow_mut().insert("item/TP-0002-BB".into(), link);
    m.sync();
    assert_eq!(m.task("TP-0001-AA").description, text);
    assert_eq!(m.task_id("TP-0002-BB"), own);
}
