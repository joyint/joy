// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Who can read a sealed chat from the command line, and after what.
//!
//! These drive the real binary against a real project, because that is
//! where the answer actually lives: the seed a session holds decides what
//! opens, and every hop in between (project.yaml, the state dir, the
//! delegation token) is part of the answer.

use std::path::Path;

const PASS: &str = "correct horse battery staple";

/// Run `joy` in `root` with its own HOME, and return stdout.
fn joy(root: &Path, home: &Path, args: &[&str]) -> String {
    let out = joy_test_env::command(crate::product::bin("joy"))
        .args(args)
        .current_dir(root)
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join(".state"))
        .output()
        .expect("joy runs");
    assert!(
        out.status.success(),
        "joy {args:?} failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// A project with one enrolled member, set up the way a person does it.
fn project(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let root = dir.join("project");
    let home = dir.join("home");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let git = |args: &[&str]| {
        joy_test_env::command("git")
            .args(args)
            .current_dir(&root)
            .output()
            .expect("git runs");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "member@joyint.test"]);
    git(&["config", "user.name", "Member"]);
    joy(
        &root,
        &home,
        &["init", "--name", "Access", "--acronym", "AC"],
    );
    joy(&root, &home, &["auth", "init", "--passphrase", PASS]);
    (root, home)
}

#[test]
fn a_passphrase_change_keeps_the_chats_readable() {
    // The wrapped-seed model (ADR-039) keeps the identity seed across a
    // passphrase change, so the chat slots stay valid and nothing has to
    // be re-wrapped. That is worth a test rather than a memory: the
    // opposite would silently cost a person their whole history, and the
    // command's own help text still claims it re-derives the keypair.
    let dir = tempfile::tempdir().unwrap();
    let (root, home) = project(dir.path());
    joy(
        &root,
        &home,
        &["chat", "new", "Lounge", "--team", "--passphrase", PASS],
    );
    joy(
        &root,
        &home,
        &[
            "chat",
            "send",
            "Lounge",
            "vor dem wechsel",
            "--passphrase",
            PASS,
        ],
    );

    joy(
        &root,
        &home,
        &[
            "auth",
            "--passphrase",
            PASS,
            "passphrase",
            "--new-passphrase",
            "ein ganz anderer satz",
        ],
    );

    let shown = joy(
        &root,
        &home,
        &[
            "chat",
            "show",
            "Lounge",
            "--passphrase",
            "ein ganz anderer satz",
        ],
    );
    assert!(
        shown.contains("vor dem wechsel"),
        "the history must survive a passphrase change: {shown}"
    );
}

/// Run `joy`, returning stdout even when the command failed (the caller
/// asserts on the content).
fn joy_try(root: &Path, home: &Path, args: &[&str]) -> String {
    let out = joy_test_env::command(crate::product::bin("joy"))
        .args(args)
        .current_dir(root)
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join(".state"))
        .output()
        .expect("joy runs");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn an_ai_reads_the_chat_with_its_own_session() {
    // An AI never has a passphrase: it acts with a token, and the
    // session that token redeems carries its key. Before this, `joy chat
    // show --session ...` answered "no chat with id ..." in a room
    // the AI is a member of, and only the platform could read, through a
    // path of its own (JOY-023E-68).
    let dir = tempfile::tempdir().unwrap();
    let (root, home) = project(dir.path());

    // Adding an AI member with its delegation is the whole gesture: the
    // token it prints carries the key that member acts with.
    let issued = joy(
        &root,
        &home,
        &[
            "project",
            "member",
            "add",
            "vibe",
            "--with-token",
            "--passphrase",
            PASS,
        ],
    );
    let token = issued
        .split(|c: char| c.is_whitespace() || c == '"')
        .find(|w| w.starts_with("joy_t_"))
        .expect("the add prints the delegation token")
        .to_string();

    joy(
        &root,
        &home,
        &["chat", "new", "Lounge", "--team", "--passphrase", PASS],
    );
    joy(
        &root,
        &home,
        &[
            "chat",
            "send",
            "Lounge",
            "hallo an alle",
            "--passphrase",
            PASS,
        ],
    );

    let redeemed = joy(&root, &home, &["auth", "--token", &token, "--json"]);
    let session = redeemed
        .split(|c: char| c.is_whitespace() || c == '"')
        .find(|w| w.starts_with("joy_s_"))
        .expect("redeeming prints the session")
        .to_string();

    let shown = joy_try(
        &root,
        &home,
        &["chat", "show", "Lounge", "--session", &session],
    );
    assert!(
        shown.contains("hallo an alle"),
        "an AI member must read the chat with its session: {shown}"
    );

    // A person's standing session brings the chat key by itself
    // (JOY-0269-BC: the session suffices); so end every session first,
    // and then no key means no content, for anyone.
    std::fs::remove_dir_all(home.join(".state")).ok();
    let empty = joy_try(&root, &home, &["chat", "show", "Lounge"]);
    assert!(
        !empty.contains("hallo an alle"),
        "no key, no content: {empty}"
    );
}

/// A one-time password as `joy project member add` prints it: three
/// groups of four upper-case letters and digits, joined by dashes.
fn is_a_one_time_password(word: &str) -> bool {
    let groups: Vec<&str> = word.split('-').collect();
    groups.len() == 3
        && groups.iter().all(|group| {
            group.len() == 4
                && group
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
}

#[test]
fn a_new_member_reads_the_team_chat_right_after_redeeming() {
    // Someone adds me to a project, I redeem the one-time password, set
    // my passphrase and open the team chat: what was written before I
    // came is there, and nobody else has to do anything first
    // (JOY-02F0-B6). A key slot used to reach a new member only with the
    // next save of a member who was already in the chat, so until
    // somebody else wrote, the newcomer saw nothing.
    const NEWCOMER: &str = "newcomer@joyint.test";
    const NEWCOMER_PASS: &str = "another sentence nobody guesses";
    let dir = tempfile::tempdir().unwrap();
    let (root, home) = project(dir.path());
    let newcomer_home = dir.path().join("newcomer-home");
    std::fs::create_dir_all(&newcomer_home).unwrap();

    joy(
        &root,
        &home,
        &["chat", "new", "Lounge", "--team", "--passphrase", PASS],
    );
    joy(
        &root,
        &home,
        &[
            "chat",
            "send",
            "Lounge",
            "written before the invitation",
            "--passphrase",
            PASS,
        ],
    );

    let invited = joy(
        &root,
        &home,
        &["project", "member", "add", NEWCOMER, "--passphrase", PASS],
    );
    let otp = invited
        .split_whitespace()
        .find(|word| is_a_one_time_password(word))
        .expect("the invitation prints a one-time password")
        .to_string();

    // The newcomer's own machine state: nothing of the founder's session.
    joy(
        &root,
        &newcomer_home,
        &[
            "auth",
            "--otp",
            &otp,
            "--user",
            NEWCOMER,
            "--passphrase",
            NEWCOMER_PASS,
        ],
    );

    let shown = joy_try(
        &root,
        &newcomer_home,
        &[
            "chat",
            "show",
            "Lounge",
            "--user",
            NEWCOMER,
            "--passphrase",
            NEWCOMER_PASS,
        ],
    );
    assert!(
        shown.contains("written before the invitation"),
        "a new member must read the team chat right after redeeming, \
         with nobody else acting in between: {shown}"
    );
}
