// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Signing in, renewing and signing out.

use msplanner::auth::CLIENT_ID;
use msplanner::commands::Call;
use msplanner::host::Error;

use crate::machine::{texts, Machine};

fn access() -> (String, String) {
    ("graph.microsoft.com".into(), "access".into())
}

fn account() -> (String, String) {
    ("login.microsoftonline.com".into(), "account".into())
}

fn signed_out() -> Machine {
    let m = Machine::new();
    m.secrets.borrow_mut().clear();
    m
}

#[test]
fn a_person_signs_in_with_a_code() {
    let m = signed_out();
    m.planner.borrow_mut().device_answers = vec![
        "authorization_pending",
        "slow_down",
        "authorization_pending",
        "ok",
    ];
    let started = m.clock.get();

    let lines = texts(&m.call().run("login").unwrap());

    assert_eq!(
        lines,
        ["Signed in to Microsoft as alice@example.com, for this project."]
    );
    assert_eq!(
        texts(&m.shown.borrow()),
        [
            "Open https://login.example.com/device",
            "Enter the code ABCD-1234",
            "Waiting for you; the code is good for 15 minutes."
        ]
    );
    assert!(
        m.clock.get() - started >= 30_000,
        "it slows down when asked"
    );
    let secrets = m.secrets.borrow();
    assert!(!secrets[&account()].contains("\"first\""));
    assert!(!secrets[&access()].contains("refresh"));
    drop(secrets);
    m.sync();
}

#[test]
fn a_refused_an_expired_and_a_cancelled_sign_in_keep_nothing() {
    let m = signed_out();
    m.planner.borrow_mut().device_answers = vec!["authorization_declined"];
    assert!(matches!(m.call().run("login"), Err(Error::Denied(_))));

    m.planner.borrow_mut().device_answers = vec!["authorization_pending"; 400];
    assert!(matches!(m.call().run("login"), Err(Error::Failed(_))));

    m.cancelled.set(true);
    assert!(matches!(m.call().run("login"), Err(Error::Failed(_))));
    assert!(m.secrets.borrow().is_empty());
}

#[test]
fn nobody_there_cannot_sign_in() {
    let m = Machine {
        attended: false,
        ..signed_out()
    };
    assert!(matches!(m.call().run("login"), Err(Error::NeedsSignIn(_))));
    assert!(m.planner.borrow().requests.is_empty());
}

#[test]
fn a_plugin_without_a_registration_says_so() {
    let m = signed_out();
    let call = Call {
        host: &m,
        client_id: CLIENT_ID,
    };
    if CLIENT_ID.starts_with("REPLACE-ME") {
        assert!(matches!(call.run("login"), Err(Error::Unavailable(_))));
        assert!(m.planner.borrow().requests.is_empty());
    }
}

#[test]
fn a_spent_token_is_renewed_and_the_new_sign_in_is_kept() {
    let m = Machine::new();
    m.secrets.borrow_mut().insert(
        access(),
        format!(r#"{{"token":"token","until":{}}}"#, m.clock.get() + 60_000),
    );
    m.sync();
    assert_eq!(m.planner.borrow().asked("/token"), 1);
    let token = m.planner.borrow().token.clone();
    assert!(m.secrets.borrow()[&access()].contains(&token));
    assert!(m.secrets.borrow()[&account()].contains(&format!("refresh-{token}")));
}

#[test]
fn a_token_microsoft_does_not_take_any_more_is_renewed_once() {
    let m = Machine::new();
    m.planner.borrow_mut().token = "another".into();
    m.sync();
    assert_eq!(m.planner.borrow().asked("/token"), 1);
}

#[test]
fn without_a_sign_in_a_command_says_how_to_sign_in() {
    let m = signed_out();
    let Err(Error::NeedsSignIn(text)) = m.call().run("sync") else {
        panic!("it syncs without a sign-in");
    };
    assert!(text.contains("joy msplanner login"), "{text}");
    assert!(m.planner.borrow().requests.is_empty());
}

#[test]
fn signing_out_removes_the_sign_in_and_nothing_else() {
    let m = Machine::new();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    let asked = m.planner.borrow().requests.len();
    let lines = texts(&m.call().run("logout").unwrap());
    assert!(lines[0].contains("alice@example.com"), "{lines:?}");
    assert!(m.secrets.borrow().is_empty());
    assert!(m.link("TP-0001-AA").is_some());
    assert_eq!(m.planner.borrow().requests.len(), asked);
    let again = texts(&m.call().run("logout").unwrap());
    assert!(again[0].starts_with("Nobody"), "{again:?}");
}

#[test]
fn signing_in_ends_the_rest_after_an_expired_sign_in() {
    let m = signed_out();
    assert!(m.call().wake().is_err());
    m.planner.borrow_mut().device_answers = vec!["ok"];
    m.call().run("login").unwrap();
    assert_eq!(m.call().wake(), Ok(()));
}

#[test]
fn the_status_names_the_account_the_plan_and_what_is_wrong() {
    let m = Machine::new();
    assert_eq!(
        texts(&m.call().run("status").unwrap()),
        [
            "Microsoft account: alice@example.com",
            "Plan: plan-1",
            "Last sync: never on this machine"
        ]
    );
    m.sync();
    let lines = texts(&m.call().run("status").unwrap());
    assert_eq!(lines[1], "Plan: Product A");
    assert!(lines[2].starts_with("Last sync: 2027-"), "{lines:?}");
    m.secrets.borrow_mut().clear();
    assert!(m.call().run("sync").is_err());
    let lines = texts(&m.call().run("status").unwrap());
    assert_eq!(lines[0], "Microsoft account: not signed in");
    assert!(
        lines[3].starts_with("Problem: nobody is signed in"),
        "{lines:?}"
    );
}

#[test]
fn joy_learns_who_is_signed_in() {
    let m = signed_out();
    assert!(m.call().choices("account", None).unwrap().is_empty());

    m.planner.borrow_mut().device_answers = vec!["ok"];
    m.call().run("login").unwrap();
    assert_eq!(
        m.call().choices("account", None).unwrap(),
        [("alice@example.com".into(), "alice@example.com".into())]
    );

    m.call().run("logout").unwrap();
    assert!(m.call().choices("account", None).unwrap().is_empty());
}
