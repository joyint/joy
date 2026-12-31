// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A clone decides its proxy only AFTER git's own system config rule is
//! applied.
//!
//! libgit2 always adds the system-wide gitconfig; git skips it when
//! `GIT_CONFIG_NOSYSTEM` is true, and `vcs::forge::git_config_environment` is
//! the one place that removes the System level from libgit2. Every entry into
//! libgit2 goes through it, including the proxy decision (`options_for` reads
//! `remote.<name>.proxy`, `http.<url>.proxy`, `http.proxy`). A clone reaches
//! libgit2 without `open`, so it could decide the proxy from a file git itself
//! ignores.
//!
//! The proof is a system gitconfig naming a proxy joy REFUSES: a decision that
//! read it says so by name and dials nothing, so the orders differ by the
//! sentence, not a timeout. Its own process: it changes the environment and
//! libgit2's search path and must be the first git action.

use std::fs;

use joy_core::vcs::forge::{self, Auth};
use joy_core::vcs::HostKind;

#[test]
fn a_clone_reads_no_proxy_from_a_system_config_git_would_not_read() {
    let home = tempfile::tempdir().unwrap();
    let system = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        system.path().join("gitconfig"),
        "[http]\n\tproxy = socks5://127.0.0.1:1080\n",
    )
    .unwrap();
    std::env::set_var("HOME", home.path());
    std::env::set_var("XDG_CONFIG_HOME", home.path().join(".config"));
    std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        std::env::remove_var(name);
    }
    // The levels are set on libgit2 itself, not through the
    // environment: on Windows the global config is also looked up under
    // USERPROFILE, where a CI runner keeps its own identity.
    unsafe {
        for level in [
            git2::ConfigLevel::Global,
            git2::ConfigLevel::XDG,
            git2::ConfigLevel::ProgramData,
        ] {
            git2::opts::set_search_path(level, home.path().to_str().unwrap()).unwrap();
        }
        git2::opts::set_search_path(git2::ConfigLevel::System, system.path().to_str().unwrap())
            .unwrap();
    }

    // An http address, because a local path takes no proxy and would never
    // reach the decision, on a closed loopback port: port 1 answers "connection
    // refused" at once, with no name to resolve.
    joy_core::vcs::contact::set_gaps("127.0.0.1=0,default=0");
    let dest = work.path().join("checkout");
    let failure = forge::clone(
        "http://127.0.0.1:1/forge.git",
        &Auth::LocalAs(HostKind::Background),
        &dest,
        forge::CLONE_DEPTH_FULL,
        &mut |_| true,
    )
    .expect_err("nothing listens on port 1");
    let text = format!("{failure:#}");
    assert!(
        !text.contains("SOCKS"),
        "the clone decided its proxy from a system config git reads nothing of: {text}"
    );
    // and it really got as far as the socket, which says the decision was made
    // and was "no proxy"
    assert!(
        !text.contains("proxy"),
        "no proxy was configured for this contact at all: {text}"
    );
    joy_core::vcs::contact::set_gaps("");
}
