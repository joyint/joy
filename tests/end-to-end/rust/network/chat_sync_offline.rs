// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A chat sync whose forge nobody serves reaches the caller as offline.
//! The forge is a port on the loopback interface that nothing listens on.

use joy_chat_store::chat_ref::sync_with_forge;

#[test]
/// The state that arrives is a DISTINGUISHING one and not the
/// `error` every JoyError carries anyway (JOY-02A3-E4): nobody
/// answers on this port, so the verdict is `offline`, and a banner
/// can say "no connection" and offer the one action the rule names
/// instead of showing a sentence and guessing at the rest.
///
/// The forge is a port on THIS machine that nothing listens on: a
/// contact that really fails on the wire, with no network and no
/// forge anywhere near the test.
fn a_chat_sync_nobody_answers_reaches_the_caller_as_offline() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("checkout");
    let repo = git2::Repository::init(&root).unwrap();
    let sig = git2::Signature::now("Seed", "seed@example.com").unwrap();
    let oid = repo.index().unwrap().write_tree().unwrap();
    {
        let tree = repo.find_tree(oid).unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "seed", &tree, &[])
            .unwrap();
    }
    // A port with no listener, which nobody else is given while the
    // case runs (JOY-02EB-84).
    let closed = joy_test_env::ClosedPort::new();
    let port = closed.port();
    repo.remote("origin", &format!("http://127.0.0.1:{port}/joyint/app.git"))
        .unwrap();
    drop(repo);

    let auth = joy_core::vcs::forge::Auth::token("x");
    let error =
        sync_with_forge(&root, &auth).expect_err("a forge nobody serves cannot answer a fetch");
    assert_eq!(
        error.failure(),
        joy_core::vcs::contact::Failure::Offline,
        "{error}"
    );
    let contact = error.contact().expect("the verdict travels with the error");
    assert_eq!(contact.failure, joy_core::vcs::contact::Failure::Offline);
    let detail = contact.detail.clone().expect("a detail line for the log");
    assert!(
        detail.starts_with("chats fetch"),
        "the operation names itself on the detail line: {detail}"
    );
}
