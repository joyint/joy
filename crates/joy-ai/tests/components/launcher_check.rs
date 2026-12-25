// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The launcher check against real child processes: a launcher that
//! answers is a launcher that works, and one that does not answer within
//! the check's time limit is stopped and counts as not working, rather
//! than holding whoever asked (the desktop's roster load waited for
//! `gh copilot -- --version` without any limit).
//!
//! Unix only: the launchers are shell scripts.

#![cfg(unix)]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Instant;

use joy_ai::ai_setup::{command_succeeds, PROBE_TIMEOUT};

fn launcher(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    let mut file = std::fs::File::create(&path).expect("write the launcher");
    file.write_all(body.as_bytes()).expect("write the launcher");
    drop(file);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
        .expect("make the launcher executable");
}

fn first_on_path(dir: &Path) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs = vec![dir.to_path_buf()];
    dirs.extend(std::env::split_paths(&path));
    std::env::set_var("PATH", std::env::join_paths(dirs).expect("a PATH"));
}

#[test]
fn a_launcher_that_answers_works_and_one_that_hangs_is_stopped_at_the_limit() {
    let dir = tempfile::tempdir().expect("a temp directory");
    launcher(dir.path(), "quick-launcher", "#!/bin/sh\necho 1.0.0\n");
    launcher(
        dir.path(),
        "hanging-launcher",
        "#!/bin/sh\nexec sleep 600\n",
    );
    first_on_path(dir.path());

    assert!(command_succeeds("quick-launcher --version"));

    let started = Instant::now();
    assert!(!command_succeeds("hanging-launcher --version"));
    let took = started.elapsed();
    assert!(
        took >= PROBE_TIMEOUT,
        "stopped at the limit, not before: {took:?}"
    );
    assert!(
        took < PROBE_TIMEOUT * 2,
        "stopped at the limit, not waited for: {took:?}"
    );
}
