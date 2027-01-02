// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plan as a person enters it, and the company it belongs to.

use msplanner::host::Error;

use crate::machine::{texts, Machine};
use crate::planner::{PLAN, TENANT};

const OTHER: &str = "ffffbbbb-0000-cccc-1111-dddd2222eeee";

fn link(plan: &str, tenant: &str) -> String {
    format!("https://planner.cloud.microsoft/webui/plan/{plan}/view/board?tid={tenant}")
}

fn with_plan(value: &str) -> Machine {
    let m = Machine::new();
    m.settings
        .borrow_mut()
        .insert("plan".into(), value.to_string());
    m
}

#[test]
fn a_link_is_taken_like_an_id() {
    let m = with_plan(&link(PLAN, TENANT));
    m.call().check("plan", &link(PLAN, TENANT)).unwrap();
    m.call().check("plan", PLAN).unwrap();
    m.add("TP-0001-AA", "Fix the door", "open");
    m.sync();
    assert_eq!(m.link("TP-0001-AA").unwrap().plan, PLAN);
}

#[test]
fn a_plan_nobody_sees_and_a_text_without_one_are_refused() {
    let m = Machine::new();
    for wrong in ["my plan", "", &link("plan-9", TENANT)] {
        assert!(
            matches!(m.call().check("plan", wrong), Err(Error::Invalid(_))),
            "{wrong:?}"
        );
    }
}

#[test]
fn a_plan_is_stored_while_the_approval_is_missing() {
    let m = Machine::new();
    m.secrets.borrow_mut().clear();
    m.planner.borrow_mut().not_approved = Some(65001);
    m.call().run("login", &[]).unwrap();
    m.call().check("plan", &link(PLAN, TENANT)).unwrap();
    assert!(m.call().check("plan", "my plan").is_err());
}

#[test]
fn signing_in_and_renewing_use_the_company_of_the_plan() {
    let m = with_plan(&link(PLAN, TENANT));
    m.call().run("login", &[]).unwrap();
    let page = format!("https://login.microsoftonline.com/{TENANT}/oauth2/v2.0");
    assert!(m.opened.borrow()[0].starts_with(&page));
    assert_eq!(m.planner.borrow().asked(&format!("{page}/token")), 2);
    assert_eq!(m.planner.borrow().asked("organizations"), 0);
}

#[test]
fn an_account_of_another_company_is_refused() {
    let m = with_plan(&link(PLAN, TENANT));
    m.secrets.borrow_mut().clear();
    m.planner.borrow_mut().other_tenant = Some(OTHER);
    let Err(Error::Denied(text)) = m.call().run("login", &[]) else {
        panic!("it takes the account");
    };
    assert!(text.contains("another company"), "{text}");
    assert!(m.secrets.borrow().is_empty());
}

#[test]
fn a_plan_of_another_company_asks_for_another_account() {
    let m = with_plan(&link(PLAN, OTHER));
    m.call().check("plan", &link(PLAN, OTHER)).unwrap();
    let Err(Error::NeedsSignIn(text)) = m.call().run("sync", &[]) else {
        panic!("it syncs with the wrong account");
    };
    assert!(text.contains("another company"), "{text}");
    let said = texts(&m.call().run("status", &[]).unwrap()).join("\n");
    assert!(said.contains("Problem: The account alice@example.com belongs to another"));
    assert!(m.planner.borrow().requests.is_empty());
}
