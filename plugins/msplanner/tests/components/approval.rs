// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What happens until the company has approved the program.

use std::time::Duration;

use msplanner::host::Error;
use msplanner::query::parameter;

use crate::machine::{texts, Machine, CLIENT};
use crate::planner::TENANT;

fn not_approved(number: u64) -> Machine {
    let m = Machine::new();
    m.secrets.borrow_mut().clear();
    m.planner.borrow_mut().not_approved = Some(number);
    m.add("TP-0001-AA", "Fix the door", "open");
    m
}

fn status(m: &Machine) -> String {
    texts(&m.call().run("status", &[]).unwrap()).join("\n")
}

fn synced(m: &Machine) -> bool {
    m.link("TP-0001-AA").is_some()
}

#[test]
fn a_missing_approval_keeps_the_sign_in_and_says_what_to_do() {
    for number in [65001, 90094] {
        let m = not_approved(number);
        let lines = texts(&m.call().run("login", &[]).unwrap()).join("\n");
        assert!(lines.starts_with("Signed in to Microsoft as alice@example.com"));

        let said = status(&m);
        assert!(
            said.contains("Microsoft account: alice@example.com\n"),
            "{said}"
        );
        assert!(said.contains("Approval: pending, nothing is synced yet"));
        let link = format!("https://login.microsoftonline.com/{TENANT}/v2.0/adminconsent?");
        for part in [&link, CLIENT, "Tasks.ReadWrite", "--all-rights"] {
            assert!(lines.contains(part) && said.contains(part), "{part}");
        }

        let Err(Error::Unavailable(_)) = m.call().run("sync", &[]) else {
            panic!("it syncs without the approval");
        };
        assert!(!synced(&m));
        assert!(!status(&m).contains("Problem"));
    }
}

#[test]
fn once_approved_the_next_look_starts_the_sync() {
    let m = not_approved(65001);
    m.call().run("login", &[]).unwrap();
    assert!(matches!(m.call().wake(), Err(Error::Unavailable(_))));
    let asked = m.planner.borrow().requests.len();
    m.pass(Duration::from_secs(1));
    assert!(m.call().wake().is_err());
    assert_eq!(m.planner.borrow().requests.len(), asked, "it rests");

    m.planner.borrow_mut().not_approved = None;
    m.pass(Duration::from_secs(5 * 60));
    assert_eq!(m.call().wake(), Ok(()));
    assert!(synced(&m));
}

#[test]
fn a_look_at_the_status_finds_the_approval_and_ends_the_rest() {
    let m = not_approved(65001);
    m.call().run("login", &[]).unwrap();
    assert!(m.call().wake().is_err());
    m.planner.borrow_mut().not_approved = None;

    let said = status(&m);
    assert!(
        !said.contains("Approval") && !said.contains("Problem"),
        "{said}"
    );
    assert_eq!(m.call().wake(), Ok(()));
    assert!(synced(&m));
}

#[test]
fn what_microsoft_does_not_say_clearly_is_no_missing_approval() {
    let m = not_approved(0);
    m.planner.borrow_mut().not_approved = None;
    m.planner.borrow_mut().refresh_refused = Some("temporarily_unavailable");
    let lines = texts(&m.call().run("login", &[]).unwrap());
    assert!(
        lines[1].starts_with("Approval: could not be checked"),
        "{lines:?}"
    );
    let said = status(&m);
    assert!(said.contains("could not be checked"), "{said}");
    assert!(!said.contains("adminconsent"));

    m.planner.borrow_mut().refresh_refused = None;
    m.sync();
    assert!(synced(&m));
}

#[test]
fn a_withdrawn_approval_does_not_end_the_sign_in() {
    let m = Machine::new();
    m.planner.borrow_mut().token = "another".into();
    m.planner.borrow_mut().not_approved = Some(65001);
    assert!(matches!(
        m.call().run("sync", &[]),
        Err(Error::Unavailable(_))
    ));
    let said = status(&m);
    assert!(said.contains("Approval: pending"), "{said}");
    assert!(!said.contains("expired"), "{said}");
}

#[test]
fn employees_may_ask_for_all_rights_at_once() {
    let m = not_approved(65001);
    m.planner.borrow_mut().not_approved = None;
    let all = [("all-rights".to_string(), "true".to_string())];
    m.call().run("login", &all).unwrap();
    assert_eq!(
        parameter(&m.opened.borrow()[0], "scope").as_deref(),
        Some("Tasks.ReadWrite User.Read User.ReadBasic.All offline_access")
    );
    m.sync();
}

#[test]
fn a_company_that_lets_nobody_sign_in_gets_the_text_too() {
    let m = not_approved(90094);
    m.planner.borrow_mut().page = Some(Some(
        "error=access_denied&error_description=AADSTS90094%3a+Administrator+consent+is+required",
    ));
    assert!(matches!(m.call().run("login", &[]), Err(Error::Denied(_))));
    let shown = texts(&m.shown.borrow()).join("\n");
    assert!(shown.contains("/v2.0/adminconsent?"), "{shown}");

    let said = status(&m);
    assert!(said.contains("Microsoft account: not signed in"), "{said}");
    assert!(said.contains("/v2.0/adminconsent?"), "{said}");
    assert!(!said.contains("--all-rights"), "{said}");
    m.call().check("plan", "plan-1").unwrap();

    m.planner.borrow_mut().page = None;
    m.planner.borrow_mut().not_approved = None;
    m.call().run("login", &[]).unwrap();
    assert!(!status(&m).contains("Approval"));
}
