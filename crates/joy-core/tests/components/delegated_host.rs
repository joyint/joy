// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The host kind under a REAL delegation session. An agent on a terminal has
//! stdin and stdout on a PTY, so the terminal alone would call it
//! `Interactive`; a live session must beat the terminal. That needs a session
//! that really loads, not a `JOY_SESSION` value that merely exists, so the test
//! mints one on disk. ONE test in its own process: `JOY_SESSION` and the state
//! directory are process state.

use chrono::Duration;
use joy_core::auth::session;
use joy_core::auth::IdentityKeypair;
use joy_core::host::HostKind;

/// Mint a session for `member` in the isolated state directory and return the
/// `JOY_SESSION` value that carries it, as the token redemption hands it to an
/// agent.
fn live_session(member: &str, ttl: Duration) -> String {
    let ephemeral_private = [7u8; 32];
    let ephemeral = IdentityKeypair::from_seed(&ephemeral_private);
    let token = session::create_session_for_ai(
        &ephemeral,
        member,
        "DLG",
        Some(ttl),
        &ephemeral.public_key().to_hex(),
        None,
        session::Delegator {
            member: Some("human@example.com".to_string()),
            grant: None,
            job: None,
        },
    );
    session::save_session("DLG", &token).unwrap();
    let sid = session::session_storage_id("DLG", &token.claims);
    session::encode_session_env(&sid, &ephemeral_private)
}

#[test]
fn a_live_session_makes_the_host_delegated_even_on_a_terminal() {
    let state = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", state.path());
    std::env::set_var("XDG_STATE_HOME", state.path().join(".state"));

    std::env::remove_var("JOY_SESSION");
    assert_eq!(HostKind::detect(true), HostKind::Interactive);
    assert_eq!(HostKind::detect(false), HostKind::Background);

    std::env::set_var("JOY_SESSION", live_session("claude", Duration::hours(1)));
    assert_eq!(HostKind::detect(true), HostKind::Delegated);
    assert_eq!(HostKind::detect(false), HostKind::Delegated);
    assert!(!HostKind::detect(true).may_ask());

    std::env::set_var("JOY_SESSION", live_session("claude", Duration::minutes(-5)));
    assert_eq!(HostKind::detect(true), HostKind::Interactive);
    assert_eq!(HostKind::detect(false), HostKind::Background);

    // A harness writes `JOY_SESSION=sid:0000`; a value that names no session is
    // no delegation.
    std::env::set_var("JOY_SESSION", "sid:0000");
    assert_eq!(HostKind::detect(true), HostKind::Interactive);
    std::env::set_var("JOY_SESSION", "");
    assert_eq!(HostKind::detect(true), HostKind::Interactive);
}
