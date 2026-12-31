// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The founding step from the command line on a machine with no git identity.
//!
//! These drive the real binary: the CLI decides the host kind once at its entry
//! point, and everything that follows hangs off that decision.

use std::path::Path;
use std::process::Output;

/// Run `joy` in `root` on a machine with no git identity: its own HOME, state
/// and config directories, and git's switch for the system-wide config.
/// `USERPROFILE`, `HOMEDRIVE` and `HOMEPATH` move with `HOME`: on Windows
/// libgit2 reads the global config from EVERY one that exists
/// (`git_win32__find_global_dirs`).
fn joy(root: &Path, home: &Path, args: &[&str]) -> Output {
    joy_test_env::command(crate::product::bin("joy"))
        .args(args)
        .current_dir(root)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("HOMEDRIVE", "")
        .env("HOMEPATH", "")
        .env("XDG_STATE_HOME", home.join(".state"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("joy runs")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A checkout directory and the person's home, both fresh.
fn machine() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    (dir, root, home)
}

/// `joy init --user a@b.c` in a repository with no git config succeeds, and the
/// enrolment enrols `a@b.c` from the same explicit `--user`: a founder with no
/// git config names `--user` at both steps. After enrolment the session names
/// the founder in this terminal, so no git config is needed.
#[test]
fn init_user_founds_and_auth_init_enrols_without_a_git_config() {
    let (_dir, root, home) = machine();

    let init = joy(
        &root,
        &home,
        &["init", "--name", "No Config", "--user", "a@b.c"],
    );
    assert!(init.status.success(), "{}", text(&init));
    let project = joy_test_env::project_text(&root);
    assert!(project.contains("a@b.c"), "{project}");

    // The enrolment takes the member from `--user`, not from git config.
    let auth = joy(
        &root,
        &home,
        &[
            "auth",
            "init",
            "--user",
            "a@b.c",
            "--passphrase",
            "correct horse battery staple",
        ],
    );
    assert!(auth.status.success(), "{}", text(&auth));
    assert!(
        text(&auth).contains("Authentication initialized for a@b.c"),
        "{}",
        text(&auth)
    );
    let project = joy_test_env::project_text(&root);
    assert!(
        project.contains("verify-key") || project.contains("verify_key"),
        "{project}"
    );

    // The session `auth init` left behind names the founder for every later
    // command in this terminal: no git config is written on this machine, here
    // or later.
    assert!(
        !home.join(".gitconfig").exists(),
        "this machine never gets a git identity"
    );
    let add = joy(&root, &home, &["add", "task", "First thing"]);
    assert!(add.status.success(), "{}", text(&add));
    let status = joy(&root, &home, &["auth", "status"]);
    assert!(status.status.success(), "{}", text(&status));
    assert!(
        text(&status).contains("Source:     your session in this terminal"),
        "the session is named as the source: {}",
        text(&status)
    );

    // Re-authenticating on a machine with no git identity means naming yourself
    // again: a bare `joy auth` reads git config, not the session it is about to
    // replace. `--user` makes the session anew.
    let again = joy(
        &root,
        &home,
        &[
            "auth",
            "--user",
            "a@b.c",
            "--passphrase",
            "correct horse battery staple",
        ],
    );
    assert!(again.status.success(), "{}", text(&again));
    assert!(text(&again).contains("a@b.c"), "{}", text(&again));
    let status = joy(&root, &home, &["auth", "status"]);
    assert!(
        text(&status).contains("a@b.c"),
        "the session names the founder: {}",
        text(&status)
    );
}

/// With no git config and nobody at the terminal (the test harness
/// is a pipe, not a terminal), `joy init` refuses with the named sentence
/// and leaves nothing behind.
#[test]
fn init_without_an_identity_and_without_a_person_refuses_by_name() {
    let (_dir, root, home) = machine();
    let init = joy(&root, &home, &["init", "--name", "Nobody"]);
    assert!(!init.status.success(), "{}", text(&init));
    assert!(
        text(&init)
            .contains("this project does not know who you are; run joy init --user <address>"),
        "{}",
        text(&init)
    );
    assert!(!root.join(".joy").exists());
}

/// A `JOY_SESSION` that names no live session is no delegation: the host stays
/// as without it (here `Background`) and refuses with the same sentence. This
/// proves only that; the delegated host case needs a terminal and is in
/// `founder_terminal.rs`.
#[test]
fn init_with_a_stale_session_value_refuses_like_a_background_host() {
    let (_dir, root, home) = machine();
    let init = joy_test_env::command(crate::product::bin("joy"))
        .args(["init", "--name", "Delegated"])
        .current_dir(&root)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("HOMEDRIVE", "")
        .env("HOMEPATH", "")
        .env("XDG_STATE_HOME", home.join(".state"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("JOY_SESSION", "sid:0000")
        .output()
        .expect("joy runs");
    assert!(!init.status.success(), "{}", text(&init));
    assert!(
        text(&init)
            .contains("this project does not know who you are; run joy init --user <address>"),
        "{}",
        text(&init)
    );
    assert!(!root.join(".joy").exists());
}

/// A commit joy writes in an anonymous mode project carries the opaque
/// `m-<hex>` id in BOTH signature fields. The git config of this checkout names
/// a person by name and address, and none of it may reach the commit.
#[test]
fn an_anonymous_project_commits_under_the_opaque_id() {
    let (_dir, root, home) = machine();

    let init = joy(
        &root,
        &home,
        &[
            "init",
            "--name",
            "Anon",
            "--user",
            "scotty@example.com",
            "--anonymous",
            "--passphrase",
            "correct horse battery staple",
        ],
    );
    assert!(init.status.success(), "{}", text(&init));

    // This machine DOES have a git identity, in the checkout itself, and
    // it is the identity `git commit` would have signed with.
    let repo = git2::Repository::open(&root).unwrap();
    let mut config = repo.config().unwrap();
    config.set_str("user.name", "Scotty Real").unwrap();
    config.set_str("user.email", "scotty@example.com").unwrap();

    std::fs::write(
        root.join(".joy/config.yaml"),
        "workflow:\n  auto-git: commit\n",
    )
    .unwrap();

    let add = joy(&root, &home, &["add", "task", "First thing"]);
    assert!(add.status.success(), "{}", text(&add));

    let head = repo.head().unwrap().peel_to_commit().unwrap();
    assert!(
        head.summary()
            .ok()
            .flatten()
            .unwrap_or("")
            .starts_with("joy: add"),
        "joy wrote the commit at HEAD: {:?}",
        head.summary().ok().flatten()
    );
    let fields = [
        head.author().name().unwrap().to_string(),
        head.author().email().unwrap().to_string(),
        head.committer().name().unwrap().to_string(),
        head.committer().email().unwrap().to_string(),
    ];
    for field in &fields {
        assert!(
            field.starts_with("m-"),
            "every signature field is the opaque member id, got {fields:?}"
        );
        assert!(!field.contains('@'), "no address in {fields:?}");
        assert!(!field.contains("Scotty"), "no person's name in {fields:?}");
    }
    assert_eq!(fields[0], fields[1]);
    assert_eq!(fields[0], fields[2]);
    assert_eq!(fields[0], fields[3]);
}
