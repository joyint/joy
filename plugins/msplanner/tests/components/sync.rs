// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What one sync does to the items and the tasks.

use std::time::Duration;

use msplanner::host::Error;
use serde_json::json;

use crate::machine::Machine;
use crate::planner::{error, Planner};

fn says(lines: &[String], what: &str) -> bool {
    lines.iter().any(|line| line.contains(what))
}

const MINUTE: Duration = Duration::from_secs(60);

#[test]
fn the_first_sync_creates_a_task_per_open_item() {
    let m = Machine::new();
    m.milestone("TP-MS-01", "Release 1");
    m.add("TP-0001-AA", "Fix the door", "in-progress");
    m.edit("TP-0001-AA", |item| {
        item.priority = "high".into();
        item.milestone = Some("TP-MS-01".into());
        item.description = Some("The hinge squeaks.".into());
        item.assignees = vec!["alice@example.com".into()];
    });
    m.add("TP-0002-BB", "Paint the fence", "new");
    m.edit("TP-0002-BB", |item| item.priority = "low".into());
    m.add("TP-0003-CC", "Old business", "closed");

    let lines = m.sync();

    assert_eq!(
        lines,
        [
            "To Planner: 0 changed, 2 created.",
            "From Planner: 0 changed, 0 created."
        ]
    );
    let door = m.task("TP-0001-AA");
    assert_eq!((door.percent, door.priority), (50, 3));
    assert_eq!(door.bucket, m.planner.borrow().bucket_named("Release 1"));
    assert_eq!(door.assigned, ["u-alice"]);
    assert!(
        door.description
            .starts_with("The hinge squeaks.\r\n\r\n--- Joy ---\r\nID: TP-0001-AA"),
        "{}",
        door.description
    );
    let fence = m.task("TP-0002-BB");
    assert_eq!((fence.percent, fence.priority), (0, 9));
    assert_eq!(
        fence.bucket,
        m.planner.borrow().bucket_named("No milestone")
    );
    assert_eq!(m.link("TP-0003-CC"), None, "a closed item gets no task");
    assert_eq!(m.link("TP-0001-AA").unwrap().agreed.title, "Fix the door");

    let before = (m.shared.borrow().clone(), m.item("TP-0001-AA"));
    m.sync();
    assert_eq!(before, (m.shared.borrow().clone(), m.item("TP-0001-AA")));
    assert!(m.planner.borrow().changes.is_empty());
    assert_eq!(m.planner.borrow().tasks.len(), 2);
}

#[test]
fn a_change_in_planner_reaches_the_item() {
    let m = Machine::new();
    m.milestone("TP-MS-01", "Release 1");
    m.add("TP-0001-AA", "Fix the door", "new");
    m.sync();
    let task = m.task_id("TP-0001-AA");
    {
        let mut planner = m.planner.borrow_mut();
        let release = planner.add_bucket("Release 1");
        planner.edit(&task, |task| {
            task.title = "Fix the front door".into();
            task.percent = 50;
            task.priority = 1;
            task.bucket = release;
            task.assigned = vec!["u-bob".into(), "u-carol".into()];
            task.description =
                "Squeaks since Monday.\r\n\r\n--- Joy ---\r\nID: TP-0001-AA\r\nType: task".into();
        });
    }

    let lines = m.sync();

    assert_eq!(lines[1], "From Planner: 1 changed, 0 created.");
    let item = m.item("TP-0001-AA");
    assert_eq!(item.title, "Fix the front door");
    assert_eq!(item.status, "in-progress");
    assert_eq!(item.priority, "critical");
    assert_eq!(item.milestone.as_deref(), Some("TP-MS-01"));
    assert_eq!(item.description.as_deref(), Some("Squeaks since Monday."));
    assert_eq!(
        item.assignees,
        ["bob@example.com"],
        "a Microsoft user who is no member stays out of Joy"
    );
    assert!(m.planner.borrow().changes.is_empty());
    assert_eq!(m.task("TP-0001-AA").assigned, ["u-bob", "u-carol"]);
}

#[test]
fn a_task_completed_in_planner_names_the_member_who_completed_it() {
    let m = Machine::new();
    for (id, title) in [("TP-0001-AA", "Door"), ("TP-0002-BB", "Fence")] {
        m.add(id, title, "open");
    }
    m.sync();
    for (id, user) in [("TP-0001-AA", "u-bob"), ("TP-0002-BB", "u-carol")] {
        m.planner.borrow_mut().edit(&m.task_id(id), |task| {
            task.percent = 100;
            task.completed_by = Some(user.into());
        });
    }

    m.sync();

    assert_eq!(m.item("TP-0001-AA").status, "closed");
    assert_eq!(m.item("TP-0002-BB").status, "closed");
    assert_eq!(
        *m.changed_by.borrow(),
        vec![
            (
                "TP-0001-AA".to_string(),
                Some("bob@example.com".to_string())
            ),
            ("TP-0002-BB".to_string(), None),
        ]
    );
}

#[test]
fn what_the_project_refuses_is_said_and_set_back_in_planner() {
    let m = Machine {
        denied: vec!["status"],
        ..Machine::new()
    };
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    let task = m.task_id("TP-0001-AA");
    m.planner.borrow_mut().edit(&task, |task| {
        task.percent = 100;
        task.title = "Fix the front door".into();
    });

    let lines = m.sync();

    let item = m.item("TP-0001-AA");
    assert_eq!(
        (item.status.as_str(), item.title.as_str()),
        ("open", "Fix the front door")
    );
    assert!(
        says(&lines, "does not let MS Planner change status"),
        "{lines:?}"
    );
    assert_eq!(m.task("TP-0001-AA").percent, 0);
}

#[test]
fn a_change_in_joy_reaches_planner() {
    let m = Machine::new();
    m.milestone("TP-MS-01", "Release 1");
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    m.edit("TP-0001-AA", |item| {
        item.title = "Oil the door".into();
        item.status = "review".into();
        item.priority = "low".into();
        item.milestone = Some("TP-MS-01".into());
        item.description = Some("Oil, do not replace.".into());
        item.assignees = vec!["bob@example.com".into(), "dave@example.com".into()];
        item.deps = vec!["TP-0009-ZZ".into()];
    });
    let wanted = m.item("TP-0001-AA");

    let lines = m.sync();

    assert_eq!(lines[0], "To Planner: 1 changed, 0 created.");
    let task = m.task("TP-0001-AA");
    assert_eq!(task.title, "Oil the door");
    assert_eq!((task.percent, task.priority), (50, 9));
    assert_eq!(task.bucket, m.planner.borrow().bucket_named("Release 1"));
    assert_eq!(task.assigned, ["u-bob"]);
    assert!(task.description.starts_with("Oil, do not replace."));
    assert!(task.description.ends_with("Depends on: TP-0009-ZZ"));
    assert!(
        says(&lines, "dave@example.com is not known to Microsoft"),
        "{lines:?}"
    );

    m.sync();
    assert_eq!(
        m.item("TP-0001-AA"),
        wanted,
        "an assignee Planner does not know stays assigned in Joy"
    );
}

#[test]
fn when_both_sides_changed_a_field_planner_counts_as_later_and_other_fields_stay() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    m.edit("TP-0001-AA", |item| {
        item.title = "Fix the door (Joy)".into();
        item.priority = "high".into();
    });
    m.planner
        .borrow_mut()
        .edit(&m.task_id("TP-0001-AA"), |task| {
            task.title = "Fix the door (Planner)".into();
        });

    m.sync();

    assert_eq!(m.item("TP-0001-AA").title, "Fix the door (Planner)");
    assert_eq!(m.item("TP-0001-AA").priority, "high");
    let task = m.task("TP-0001-AA");
    assert_eq!(
        (task.title.as_str(), task.priority),
        ("Fix the door (Planner)", 3)
    );
}

#[test]
fn a_change_made_in_planner_while_joy_writes_is_merged_and_not_overwritten() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    let task = m.task_id("TP-0001-AA");
    m.edit("TP-0001-AA", |item| item.priority = "high".into());
    m.planner.borrow_mut().meanwhile = Some(Box::new(move |planner: &mut Planner| {
        planner.edit(&task, |task| task.title = "Fix the front door".into());
    }));

    m.sync();

    assert_eq!(m.item("TP-0001-AA").title, "Fix the front door");
    let task = m.task("TP-0001-AA");
    assert_eq!(
        (task.title.as_str(), task.priority),
        ("Fix the front door", 3)
    );
}

#[test]
fn a_deletion_in_planner_is_noted_and_the_task_returns_with_the_next_change() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    m.planner.borrow_mut().tasks.clear();

    let lines = m.sync();
    assert!(says(&lines, "No longer in Planner: 1"), "{lines:?}");
    assert!(m.link("TP-0001-AA").unwrap().gone);
    assert_eq!(m.item("TP-0001-AA").status, "open");
    m.sync();
    assert!(m.planner.borrow().tasks.is_empty());

    m.edit("TP-0001-AA", |item| {
        item.title = "Fix the door, really".into()
    });
    m.sync();
    assert!(!m.link("TP-0001-AA").unwrap().gone);
    assert_eq!(m.task("TP-0001-AA").title, "Fix the door, really");
}

#[test]
fn a_task_the_list_does_not_name_yet_is_not_deleted() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    let task = m.task_id("TP-0001-AA");
    m.planner.borrow_mut().unlisted.insert(task);
    m.sync();
    assert!(!m.link("TP-0001-AA").unwrap().gone);
}

#[test]
fn a_task_made_in_planner_becomes_an_item() {
    let m = Machine::new();
    m.milestone("TP-MS-01", "Release 1");
    let task = {
        let mut planner = m.planner.borrow_mut();
        let release = planner.add_bucket("Release 1");
        let id = planner.add_task("Mow the lawn", &release);
        planner.edit(&id, |task| {
            task.priority = 3;
            task.description = "Before the weekend.".into();
            task.assigned = vec!["u-bob".into()];
            task.created_by = Some("u-bob".into());
        });
        id
    };

    let lines = m.sync();

    assert_eq!(lines[1], "From Planner: 0 changed, 1 created.");
    let item = m.item_titled("Mow the lawn");
    assert_eq!((item.status.as_str(), item.kind.as_str()), ("new", "task"));
    assert_eq!(item.priority, "high");
    assert_eq!(item.milestone.as_deref(), Some("TP-MS-01"));
    assert_eq!(item.description.as_deref(), Some("Before the weekend."));
    assert_eq!(item.assignees, ["bob@example.com"]);
    assert_eq!(
        m.changed_by.borrow()[0].1.as_deref(),
        Some("bob@example.com")
    );
    assert_eq!(m.task_id(&item.id), task);
    let text = m.task(&item.id).description;
    assert!(text.contains(&format!("ID: {}", item.id)), "{text}");
    assert!(!text.contains("Claimed"), "{text}");

    m.sync();
    assert_eq!(m.items.borrow().len(), 1);
}

#[test]
fn a_task_stays_in_a_bucket_of_the_team_until_the_milestone_changes() {
    let m = Machine::new();
    m.milestone("TP-MS-01", "Release 1");
    let doing = m.planner.borrow_mut().add_bucket("Doing");
    m.planner.borrow_mut().add_task("Mow the lawn", &doing);
    m.sync();
    m.sync();
    let id = m.item_titled("Mow the lawn").id;
    assert_eq!(m.task(&id).bucket, doing);
    assert_eq!(m.item(&id).milestone, None);

    m.edit(&id, |item| item.milestone = Some("TP-MS-01".into()));
    m.sync();
    assert_eq!(
        m.task(&id).bucket,
        m.planner.borrow().bucket_named("Release 1")
    );
}

#[test]
fn a_renamed_milestone_takes_its_tasks_along() {
    let m = Machine::new();
    m.milestone("TP-MS-01", "Release 1");
    m.add("TP-0001-AA", "Fix the door", "open");
    m.edit("TP-0001-AA", |item| {
        item.milestone = Some("TP-MS-01".into())
    });
    m.sync();
    m.milestones.borrow_mut()[0].title = "Spring".into();
    m.sync();
    assert_eq!(
        m.task("TP-0001-AA").bucket,
        m.planner.borrow().bucket_named("Spring")
    );
    assert_eq!(m.item("TP-0001-AA").milestone.as_deref(), Some("TP-MS-01"));
}

#[test]
fn one_refused_task_does_not_hold_back_the_others() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.add("TP-0002-BB", "Paint the fence", "open");
    m.sync();
    m.edit("TP-0001-AA", |item| item.title = "Door".into());
    m.edit("TP-0002-BB", |item| item.title = "Fence".into());
    let door = m.task_id("TP-0001-AA");
    m.planner.borrow_mut().meanwhile = Some(Box::new(move |planner: &mut Planner| {
        planner.tasks.remove(&door);
    }));
    let lines = m.sync();
    assert!(says(&lines, "TP-0001-AA: "), "{lines:?}");
    assert_eq!(m.task("TP-0002-BB").title, "Fence");
}

// --- several machines -----------------------------------------------------

#[test]
fn a_colleague_finds_the_task_of_an_item_by_its_id() {
    let alice = Machine::new();
    alice.add("TP-0001-AA", "Fix the door", "open");
    let bob = alice.colleague();
    alice.sync();
    bob.sync();
    assert_eq!(alice.planner.borrow().tasks.len(), 1);
    assert_eq!(bob.task_id("TP-0001-AA"), alice.task_id("TP-0001-AA"));
}

#[test]
fn a_colleague_without_the_agreed_values_overwrites_nothing() {
    let alice = Machine::new();
    alice.add("TP-0001-AA", "Fix the door", "open");
    let bob = alice.colleague();
    alice.sync();
    alice.edit("TP-0001-AA", |item| item.status = "closed".into());
    alice.sync();

    let lines = bob.sync();
    assert!(
        says(&lines, "has not arrived here through Git yet"),
        "{lines:?}"
    );
    assert_eq!(alice.task("TP-0001-AA").percent, 100);
    assert_eq!(bob.item("TP-0001-AA").status, "open");
    assert_eq!(bob.link("TP-0001-AA"), None);

    bob.pass(MINUTE * 60 * 24);
    bob.sync();
    assert_eq!(
        alice.task("TP-0001-AA").percent,
        0,
        "after a day the item stands"
    );
}

#[test]
fn a_colleague_with_the_agreed_values_takes_the_change() {
    let alice = Machine::new();
    alice.add("TP-0001-AA", "Fix the door", "open");
    alice.sync();
    let bob = alice.colleague();
    alice.edit("TP-0001-AA", |item| item.status = "closed".into());
    alice.sync();
    bob.sync();
    assert_eq!(bob.item("TP-0001-AA").status, "closed");
    assert_eq!(bob.link("TP-0001-AA"), alice.link("TP-0001-AA"));
}

#[test]
fn only_one_of_two_makes_the_item_of_a_new_task() {
    let alice = Machine::new();
    let bob = alice.colleague();
    let bucket = alice.planner.borrow_mut().add_bucket("To do");
    let task = alice.planner.borrow_mut().add_task("Mow the lawn", &bucket);
    let claimed = task.clone();
    alice.planner.borrow_mut().meanwhile = Some(Box::new(move |planner: &mut Planner| {
        planner.edit(&claimed, |task| {
            task.description =
                "--- Joy ---\nClaimed: 0000000000000001 until 2100-01-01T00:00:00Z".into();
        });
    }));

    alice.sync();
    bob.sync();

    assert!(alice.items.borrow().is_empty());
    assert!(
        bob.items.borrow().is_empty(),
        "a claim holds the others back"
    );
    assert!(alice.planner.borrow().tasks[&task]
        .description
        .contains("0000000000000001"));
}

#[test]
fn a_claim_runs_out_and_somebody_else_takes_over() {
    let alice = Machine::new();
    let bob = alice.colleague();
    let bucket = alice.planner.borrow_mut().add_bucket("To do");
    alice.planner.borrow_mut().add_task("Mow the lawn", &bucket);
    alice.sync();
    let item = alice.item_titled("Mow the lawn");
    let task = alice.task_id(&item.id);
    let until = (alice.clock.get() + 600_000) / 1000;
    let until = chrono::DateTime::from_timestamp(i64::try_from(until).unwrap(), 0).unwrap();
    alice.planner.borrow_mut().edit(&task, |task| {
        task.description = format!(
            "Soon.\n\n--- Joy ---\nClaimed: 01 until {}",
            until.to_rfc3339()
        );
    });

    bob.sync();
    assert!(bob.items.borrow().is_empty());
    bob.pass(MINUTE * 11);
    bob.sync();
    let taken = bob.item_titled("Mow the lawn");
    assert_eq!(taken.description.as_deref(), Some("Soon."));
}

#[test]
fn a_refused_item_gives_the_task_back() {
    let m = Machine {
        may_create: false,
        ..Machine::new()
    };
    let bucket = m.planner.borrow_mut().add_bucket("To do");
    let task = m.planner.borrow_mut().add_task("Mow the lawn", &bucket);
    let lines = m.sync();
    assert!(says(&lines, "no items from MS Planner here"), "{lines:?}");
    assert_eq!(m.planner.borrow().tasks[&task].description, "");
}

#[test]
fn a_second_task_for_an_item_is_said_and_makes_no_item() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    let bucket = m.planner.borrow().bucket_named("No milestone");
    let copy = m.planner.borrow_mut().add_task("Fix the door", &bucket);
    let text = m.task("TP-0001-AA").description;
    m.planner
        .borrow_mut()
        .edit(&copy, |task| task.description = text);
    let lines = m.sync();
    assert!(says(&lines, "more than one task in Planner"), "{lines:?}");
    assert_eq!(m.items.borrow().len(), 1);
}

#[test]
fn a_task_of_an_unknown_item_is_left_alone() {
    let m = Machine::new();
    let bucket = m.planner.borrow_mut().add_bucket("To do");
    let task = m.planner.borrow_mut().add_task("From elsewhere", &bucket);
    m.planner.borrow_mut().edit(&task, |task| {
        task.description = "--- Joy ---\nID: TP-0042-AA".into();
    });
    m.sync();
    assert!(m.items.borrow().is_empty());
    assert!(m.planner.borrow().changes.is_empty());
}

#[test]
fn two_items_with_one_task_settle_on_the_one_it_names() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Mow the lawn", "new");
    m.add("TP-0002-BB", "Mow the lawn", "new");
    m.sync();
    let second = m.link("TP-0002-BB").unwrap();
    let orphan = m.task_id("TP-0001-AA");
    m.planner.borrow_mut().tasks.remove(&orphan);
    m.shared.borrow_mut().insert(
        "item/TP-0001-AA".into(),
        serde_json::to_string(&second).unwrap(),
    );

    let lines = m.sync();

    assert!(says(&lines, "had the same task"), "{lines:?}");
    assert!(m.link("TP-0001-AA").unwrap().gone);
    assert!(!m.link("TP-0002-BB").unwrap().gone);
    assert!(m.task("TP-0002-BB").description.contains("ID: TP-0002-BB"));
}

// --- the plan -------------------------------------------------------------

#[test]
fn without_a_plan_or_with_a_lost_one_the_sync_says_so() {
    let m = Machine::new();
    m.settings.borrow_mut().remove("plan");
    assert!(matches!(
        m.call().run("sync", &[]),
        Err(Error::Unavailable(_))
    ));
    m.settings
        .borrow_mut()
        .insert("plan".into(), "plan-9".into());
    assert!(matches!(m.call().run("sync", &[]), Err(Error::NotFound(_))));
}

#[test]
fn another_plan_gets_tasks_of_its_own() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    let mut link = json!(m.link("TP-0001-AA").unwrap());
    link["plan"] = json!("plan-old");
    link["task"] = json!("task-old");
    m.shared
        .borrow_mut()
        .insert("item/TP-0001-AA".into(), link.to_string());
    m.planner.borrow_mut().tasks.clear();
    m.sync();
    assert_eq!(m.planner.borrow().tasks.len(), 1);
    assert_eq!(m.task("TP-0001-AA").title, "Fix the door");
}

#[test]
fn a_plan_is_chosen_from_the_persons_own() {
    let m = Machine::new();
    let call = m.call();
    let all = call.choices("plan", None).unwrap();
    assert_eq!(
        all,
        [
            ("plan-2".to_string(), "Kitchen".to_string()),
            ("plan-1".to_string(), "Product A".to_string())
        ]
    );
    assert_eq!(call.choices("plan", Some("kit")).unwrap().len(), 1);
    assert_eq!(call.check("plan", "plan-1"), Ok(()));
    let Err(Error::Invalid(text)) = call.check("plan", "plan-9") else {
        panic!("an unknown plan is taken");
    };
    assert!(text.contains("plan-2 (Kitchen)"), "{text}");
    assert_eq!(call.check("interval", "10"), Ok(()));
    assert!(call.check("interval", "often").is_err());
    assert!(call.check("colour", "blue").is_err());
}

#[test]
fn a_server_in_trouble_changes_nothing_in_joy() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    let before = (m.items.borrow().clone(), m.shared.borrow().clone());
    m.planner.borrow_mut().instead = vec![error(502, "bad gateway")];
    assert!(matches!(
        m.call().run("sync", &[]),
        Err(Error::Unreachable(_))
    ));
    assert_eq!(
        before,
        (m.items.borrow().clone(), m.shared.borrow().clone())
    );
    assert!(m.locks.borrow().is_empty());
}
