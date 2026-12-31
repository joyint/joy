// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A host that is only reachable through a jump is refused by name. libssh2
//! never opens a socket (the string "proxy" does not occur in its sources) and
//! libgit2 opens a plain TCP connection to the host in the URL, so a
//! `ProxyCommand` host would fail with a DNS or connect error that names the
//! wrong cause.
//!
//! Own process: it moves HOME, which is process state.

use joy_core::vcs::forge::Auth;
use joy_core::vcs::{contact, ssh_config, HostKind};

#[test]
fn a_jump_host_is_refused_by_name_and_never_looked_up() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
    std::fs::write(
        home.path().join(".ssh").join("config"),
        "Host jump.example.invalid\n  ProxyCommand /usr/bin/corkscrew proxy 8080 %h %p\n\
         \nHost hop.example.invalid\n  ProxyJump bastion.example.invalid\n\
         \nHost plain.example.invalid\n  User deploy\n\
         \nHost *\n  ServerAliveInterval 60\n\
         \nMatch exec \"nc -z vpn.corp.invalid 22\"\n  ProxyJump gateway.corp.invalid\n",
    )
    .unwrap();
    std::env::set_var("HOME", home.path());
    std::env::set_var("USERPROFILE", home.path());

    let sentence = ssh_config::refusal_for_url("git@jump.example.invalid:o/r.git")
        .expect("the jump host is refused");
    assert_eq!(
        sentence,
        "This host uses ProxyCommand in your ssh config. joy cannot run a proxy helper; \
         use the https remote for this host or remove the rule."
    );
    assert!(
        ssh_config::refusal_for_url("git@hop.example.invalid:o/r.git")
            .expect("the jump host is refused")
            .contains("ProxyJump")
    );
    assert!(ssh_config::refusal_for_url("git@plain.example.invalid:o/r.git").is_none());
    assert!(ssh_config::refusal_for_url("https://jump.example.invalid/o/r.git").is_none());
    // ssh2-config does not know the `Match` keyword: without joy's own scoping,
    // the ProxyJump of the `Match exec` block at the end of the file would
    // belong to the `Host *` block above it and joy would refuse every ssh
    // remote.
    assert!(ssh_config::refusal_for_url("git@github.com:o/r.git").is_none());
    assert!(ssh_config::refusal_for_url("git@plain.example.invalid:o/r.git").is_none());

    // The contact stops before any lookup. A refusal opens no socket, so it
    // spends no turn of the host's gap and two in a row do not wait out a
    // throttle.
    contact::set_gaps("jump.example.invalid=5000,default=0");
    let dest = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let failed = forge_clone("git@jump.example.invalid:o/r.git", &dest.path().join("c"));
    let again = forge_clone("git@jump.example.invalid:o/r.git", &dest.path().join("d"));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "a refusal that never opens a socket must not wait out the host's gap"
    );
    assert!(again.contains("ProxyCommand"), "{again}");
    assert!(failed.contains("ProxyCommand"), "{failed}");
    for wrong in ["resolve", "dns", "getaddrinfo", "connect"] {
        assert!(
            !failed.to_ascii_lowercase().contains(wrong),
            "the refusal must not read like a network failure: {failed}"
        );
    }
}

fn forge_clone(url: &str, dest: &std::path::Path) -> String {
    joy_core::vcs::forge::clone(
        url,
        &Auth::local(HostKind::Background),
        dest,
        joy_core::vcs::forge::CLONE_DEPTH_FULL,
        &mut |_| true,
    )
    .expect_err("a jump host cannot be cloned")
    .to_string()
}
