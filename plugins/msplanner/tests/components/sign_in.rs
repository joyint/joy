// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Signing in, renewing and signing out.

use msplanner::host::Error;
use msplanner::query::parameter;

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
fn a_person_signs_in_in_the_browser() {
    let m = signed_out();

    let lines = texts(&m.call().run("login", &[]).unwrap());

    assert_eq!(
        lines,
        ["Signed in to Microsoft as alice@example.com, for this project."]
    );
    let opened = m.opened.borrow()[0].clone();
    assert!(
        opened.starts_with("https://login.microsoftonline.com/organizations/"),
        "{opened}"
    );
    assert_eq!(
        parameter(&opened, "scope").as_deref(),
        Some("User.Read offline_access")
    );
    assert_eq!(
        texts(&m.shown.borrow()),
        ["Waiting for your browser; you have 10 minutes."]
    );
    let secrets = m.secrets.borrow();
    assert!(!secrets[&account()].contains("refresh-first"));
    assert!(!secrets[&access()].contains("refresh"));
    assert_eq!(secrets.len(), 2);
    drop(secrets);
    m.sync();
}

#[test]
fn a_sign_in_runs_in_two_steps_where_the_host_wants_it() {
    let m = signed_out();
    let start = [("start".to_string(), "true".to_string())];
    let lines = texts(&m.call().run("login", &start).unwrap());
    assert_eq!(lines, ["The sign-in to Microsoft has started."]);
    let opened = m.opened.borrow()[0].clone();
    let query = m.planner.borrow_mut().browse(&opened).unwrap();

    let returned = [("returned".to_string(), query)];
    let lines = texts(&m.call().run("login", &returned).unwrap());
    assert!(lines[0].starts_with("Signed in"), "{lines:?}");

    let again = m.call().run("login", &returned);
    assert!(matches!(again, Err(Error::Denied(_))), "it is good once");
}

#[test]
fn a_browser_from_another_sign_in_is_turned_away() {
    let m = signed_out();
    let start = [("start".to_string(), "true".to_string())];
    m.call().run("login", &start).unwrap();
    let started = m.secrets.borrow().clone();
    for query in ["code=c&state=another", "code=c", "code=c&state="] {
        *m.secrets.borrow_mut() = started.clone();
        let returned = [("returned".to_string(), query.to_string())];
        let refused = m.call().run("login", &returned);
        assert!(matches!(refused, Err(Error::Denied(_))), "{query}");
    }
    assert!(m.planner.borrow().requests.is_empty());
    assert!(m.secrets.borrow().is_empty());
}

#[test]
fn a_refused_a_forgotten_and_a_cancelled_sign_in_keep_nothing() {
    let m = signed_out();
    m.planner.borrow_mut().page = Some(Some("error=access_denied"));
    assert!(matches!(m.call().run("login", &[]), Err(Error::Denied(_))));

    m.planner.borrow_mut().page = Some(None);
    assert!(matches!(m.call().run("login", &[]), Err(Error::Failed(_))));

    m.cancelled.set(true);
    assert!(matches!(m.call().run("login", &[]), Err(Error::Failed(_))));
    assert!(m.secrets.borrow().is_empty());
}

#[test]
fn without_a_way_back_for_a_browser_it_says_so() {
    let m = Machine {
        redirect: None,
        ..signed_out()
    };
    let Err(Error::Unavailable(text)) = m.call().run("login", &[]) else {
        panic!("it signs in without a browser");
    };
    assert!(text.contains("browser"), "{text}");
    assert!(m.opened.borrow().is_empty());
}

#[test]
fn an_address_that_does_not_open_is_shown() {
    let m = Machine {
        opens_browser: false,
        ..signed_out()
    };
    m.call().run("login", &[]).unwrap();
    let shown = texts(&m.shown.borrow());
    assert!(shown[0].contains(&m.opened.borrow()[0]), "{shown:?}");
}

#[test]
fn nobody_there_cannot_sign_in() {
    let m = Machine {
        attended: false,
        ..signed_out()
    };
    assert!(matches!(
        m.call().run("login", &[]),
        Err(Error::NeedsSignIn(_))
    ));
    assert!(m.opened.borrow().is_empty());
}

#[test]
fn without_a_client_id_it_says_who_sets_it() {
    let m = signed_out();
    m.settings.borrow_mut().remove("client-id");
    let Err(Error::Unavailable(text)) = m.call().run("login", &[]) else {
        panic!("it signs in without a client ID");
    };
    assert!(text.contains("administrator"), "{text}");
    assert!(
        text.contains("joy msplanner config set client-id"),
        "{text}"
    );
    assert!(m.opened.borrow().is_empty());
}

#[test]
fn another_client_id_wants_a_new_sign_in() {
    let m = Machine::new();
    m.set("client-id", "11112222-bbbb-3333-cccc-4444dddd5555");
    let call = m.call();
    let Err(Error::NeedsSignIn(text)) = call.run("sync", &[]) else {
        panic!("it goes on with the old sign-in");
    };
    assert!(text.contains("client ID"), "{text}");
    assert!(m.planner.borrow().requests.is_empty());
    let lines = texts(&call.run("status", &[]).unwrap());
    assert!(
        lines.iter().any(|line| line.contains("client ID")),
        "{lines:?}"
    );
    call.run("login", &[]).unwrap();
    call.run("sync", &[]).unwrap();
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
    let Err(Error::NeedsSignIn(text)) = m.call().run("sync", &[]) else {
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
    let lines = texts(&m.call().run("logout", &[]).unwrap());
    assert!(lines[0].contains("alice@example.com"), "{lines:?}");
    assert!(m.secrets.borrow().is_empty());
    assert!(m.link("TP-0001-AA").is_some());
    assert_eq!(m.planner.borrow().requests.len(), asked);
    let again = texts(&m.call().run("logout", &[]).unwrap());
    assert!(again[0].starts_with("Nobody"), "{again:?}");
}

#[test]
fn signing_in_ends_the_rest_after_an_expired_sign_in() {
    let m = signed_out();
    assert!(m.call().wake().is_err());
    m.call().run("login", &[]).unwrap();
    assert_eq!(m.call().wake(), Ok(()));
}

#[test]
fn the_status_names_the_account_the_plan_and_what_is_wrong() {
    let m = Machine::new();
    assert_eq!(
        texts(&m.call().run("status", &[]).unwrap()),
        [
            "Microsoft account: alice@example.com",
            "Plan: plan-1",
            "Last sync: never on this machine"
        ]
    );
    m.sync();
    let lines = texts(&m.call().run("status", &[]).unwrap());
    assert_eq!(lines[1], "Plan: Product A");
    assert!(lines[2].starts_with("Last sync: 2027-"), "{lines:?}");
    m.secrets.borrow_mut().clear();
    assert!(m.call().run("sync", &[]).is_err());
    let lines = texts(&m.call().run("status", &[]).unwrap());
    assert_eq!(lines[0], "Microsoft account: not signed in");
    assert!(
        lines[3].starts_with("Problem: Nobody is signed in"),
        "{lines:?}"
    );
}

#[test]
fn joy_learns_who_is_signed_in() {
    let m = signed_out();
    assert!(m.call().choices("account", None).unwrap().is_empty());

    m.call().run("login", &[]).unwrap();
    assert_eq!(
        m.call().choices("account", None).unwrap(),
        [("alice@example.com".into(), "alice@example.com".into())]
    );

    m.call().run("logout", &[]).unwrap();
    assert!(m.call().choices("account", None).unwrap().is_empty());
}
