// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! How the plugin stands, as its page shows it.

use msplanner::commands::Standing;

use crate::machine::{texts, Machine};

const OTHER: &str = "ffffbbbb-0000-cccc-1111-dddd2222eeee";

/// Asked with a spent token, and with no more than two requests and no sync.
fn standing(m: &Machine) -> Standing {
    m.secrets
        .borrow_mut()
        .remove(&("graph.microsoft.com".to_string(), "access".to_string()));
    m.add("TP-0001-AA", "Fix the door", "open");
    let before = m.planner.borrow().requests.len();
    let standing = m.call().standing().unwrap();
    assert!(m.planner.borrow().requests.len() - before <= 2);
    assert!(m.link("TP-0001-AA").is_none());
    standing
}

fn wants_sign_in(m: &Machine, why: &str) {
    match standing(m) {
        Standing::NeedsSignIn(text) => assert!(text.contains(why), "{text}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn signed_in_approved_and_with_a_plan_it_is_ready() {
    let m = Machine::new();
    assert_eq!(
        standing(&m),
        Standing::Ready("Signed in to Microsoft as alice@example.com.".into())
    );
}

#[test]
fn a_missing_setting_needs_setup() {
    let m = Machine::new();
    m.settings.borrow_mut().remove("plan");
    assert!(matches!(standing(&m), Standing::NeedsSetup(text) if text.contains("plan")));
    m.settings.borrow_mut().remove("client-id");
    assert!(matches!(standing(&m), Standing::NeedsSetup(text) if text.contains("client ID")));
}

#[test]
fn what_a_new_sign_in_helps_against_asks_for_one() {
    let m = Machine::new();
    m.planner.borrow_mut().refresh_refused = Some("invalid_grant");
    wants_sign_in(&m, "expired");

    let m = Machine::new();
    m.set("client-id", "11112222-bbbb-3333-cccc-4444dddd5555");
    wants_sign_in(&m, "client ID");

    let m = Machine::new();
    let link = format!("https://planner.cloud.microsoft/webui/plan/plan-1?tid={OTHER}");
    m.set("plan", &link);
    wants_sign_in(&m, "another company");

    let m = Machine::new();
    m.secrets.borrow_mut().clear();
    wants_sign_in(&m, "Nobody is signed in");
}

#[test]
fn a_missing_approval_is_pending_and_carries_the_text() {
    let m = Machine::new();
    m.planner.borrow_mut().not_approved = Some(65001);
    let Standing::Pending {
        lines,
        then_sign_in: false,
        ..
    } = standing(&m)
    else {
        panic!("it is not pending");
    };
    let text = texts(&lines).join("\n");
    assert!(
        text.contains("Text for your company's IT:\nHello,"),
        "{text}"
    );

    m.planner.borrow_mut().not_approved = None;
    assert!(matches!(standing(&m), Standing::Ready(_)));
}

#[test]
fn a_network_that_fails_is_unknown_even_while_the_approval_was_missing() {
    let m = Machine::new();
    m.planner.borrow_mut().not_approved = Some(65001);
    assert!(matches!(standing(&m), Standing::Pending { .. }));
    m.offline.set(true);
    assert!(matches!(standing(&m), Standing::Unknown(_)));
    m.offline.set(false);
    m.planner.borrow_mut().not_approved = None;
    m.planner.borrow_mut().refresh_refused = Some("temporarily_unavailable");
    assert!(matches!(standing(&m), Standing::Unknown(_)));
}

#[test]
fn a_client_id_is_a_guid() {
    let m = Machine::new();
    m.call()
        .check("client-id", " 00001111-AAAA-2222-bbbb-3333cccc4444 ")
        .unwrap();
    for wrong in ["", "my program", "00001111-aaaa-2222-bbbb"] {
        assert!(m.call().check("client-id", wrong).is_err(), "{wrong:?}");
    }
}
