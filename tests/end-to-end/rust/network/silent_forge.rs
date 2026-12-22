// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A fetch from a forge that accepts the connection and then says
//! nothing: joy's own bound ends it. The forge is a listener on the
//! loopback interface that the test starts.

use joy_core::vcs::forge::{fetch_branch, Auth};

#[test]
/// A forge that accepts the connection and then says nothing, the way
/// Codeberg's proxy did on 2026-09-03 before its own 504 at thirty
/// seconds: the fetch gives up on our socket bound (JP-0115-EC), not
/// on the forge's. The listener answers nothing for longer than the
/// bound, so the fetch's return is the bound firing.
fn a_silent_forge_is_given_up_on_within_the_bound() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        // accept and hold every connection without a byte in reply
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept() {
            held.push(stream);
            if held.len() > 8 {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let repo = git2::Repository::init(tmp.path()).unwrap();
    let sig = git2::Signature::now("Seed", "seed@example.com").unwrap();
    let tree = repo
        .find_tree(repo.index().unwrap().write_tree().unwrap())
        .unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, "seed", &tree, &[])
        .unwrap();
    repo.remote("origin", &format!("http://127.0.0.1:{port}/silent.git"))
        .unwrap();

    let started = std::time::Instant::now();
    let result = fetch_branch(tmp.path(), &Auth::token("x"));
    let took = started.elapsed();
    let error = result.expect_err("a silent forge cannot deliver a branch");
    // and the state is "nobody answered", not a certificate fault:
    // the bound surfaces as libgit2's raw EAGAIN under class Ssl
    // (JOY-0278-85), and the classifier reads it for what it is
    let sentence = error.to_string();
    assert_eq!(
        joy_core::vcs::contact::failure_of(&error),
        joy_core::vcs::contact::Failure::Offline,
        "the bound fired: {sentence}"
    );
    assert!(
        sentence.contains("No connection to 127.0.0.1"),
        "the sentence names the host: {sentence}"
    );
    // libgit2's own words stay in the detail line, and
    // where joy's own bound fired instead there are none: WinHTTP
    // reads neither libgit2 option and never returned, so the
    // detail is joy's own sentence and says so (`super::bound`).
    let detail = joy_core::vcs::contact::detail_of(&error).unwrap_or_default();
    assert!(!sentence.contains("libgit2"), "sentence {sentence:?}");
    assert!(
        detail.starts_with("libgit2:") || detail.starts_with("joy:"),
        "sentence {sentence:?}, detail {detail:?}"
    );
    #[cfg(windows)]
    assert!(
        detail.starts_with("joy:"),
        "WinHTTP has no socket bound, so this must be joy's own: {detail:?}"
    );
    assert!(
        took >= std::time::Duration::from_secs(10) && took < std::time::Duration::from_secs(25),
        "gave up after {took:?}: expected joy's own bound or the 15s socket bound, not the forge's timing"
    );
    assert_eq!(
        unsafe { git2::opts::get_server_connect_timeout_in_milliseconds() }.unwrap(),
        10_000
    );
}
