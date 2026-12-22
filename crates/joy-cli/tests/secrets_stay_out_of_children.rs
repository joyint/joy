// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A passphrase given to joy never reaches a process joy starts
//! (JOY-02FE-EF), driven through the real binary.
//!
//! joy used to write `--passphrase` into its own environment as
//! `JOY_PASSPHRASE`, and every child inherited it: a forge connector and
//! the `gh` or `curl` it runs, a credential helper, the editor. The
//! editor is the child a person starts most directly, so it stands in
//! for all of them here: it writes the environment it was given.

#![cfg(unix)]

// Nothing of the developer's shell and session reaches this binary
// (JOY-02BB-C7).
joy_test_env::isolate!();

use std::path::{Path, PathBuf};
use std::process::Output;

const PASSPHRASE: &str = "correct horse battery staple";

struct Machine {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join(".gitconfig"),
            "[user]\n\temail = a@b.c\n\tname = Somebody\n",
        )
        .unwrap();
        Machine {
            _dir: dir,
            root,
            home,
        }
    }

    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut command = joy_test_env::command(env!("CARGO_BIN_EXE_joy"));
        command
            .args(args)
            .current_dir(&self.root)
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", self.home.join(".state"))
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("GIT_CONFIG_NOSYSTEM", "1");
        command
    }

    fn joy(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("joy runs")
    }

    /// An editor that writes the environment it was started with into
    /// `seen` and a comment into the file it was given.
    fn editor(&self, seen: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = self.home.join("editor.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nenv > '{}'\necho 'a note' > \"$1\"\n",
                seen.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    /// A project with one item, its founder enrolled.
    fn a_project_with_an_item(&self) -> String {
        let init = self.joy(&["init", "--name", "Ledger", "--acronym", "LG"]);
        assert!(init.status.success(), "{}", text(&init));
        let auth = self.joy(&["auth", "init", "--passphrase", PASSPHRASE]);
        assert!(auth.status.success(), "{}", text(&auth));
        let add = self.joy(&["add", "task", "Count the coins", "--json"]);
        assert!(add.status.success(), "{}", text(&add));
        let json: serde_json::Value = serde_json::from_slice(&add.stdout).expect("json");
        json["data"]["id"].as_str().expect("an id").to_string()
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn the_passphrase_flag_does_not_reach_the_editor() {
    let machine = Machine::new();
    let id = machine.a_project_with_an_item();
    let seen = machine.home.join("child.env");
    let editor = machine.editor(&seen);
    let out = machine.joy(&[
        "comment",
        &id,
        "--editor",
        editor.to_str().unwrap(),
        "--passphrase",
        PASSPHRASE,
    ]);
    assert!(out.status.success(), "{}", text(&out));
    let env = std::fs::read_to_string(&seen).expect("the editor ran");
    assert!(!env.contains("JOY_PASSPHRASE"), "{env}");
    assert!(!env.contains(PASSPHRASE), "{env}");
}

/// `JOY_PASSPHRASE` stays an input joy reads, and stays joy's: the
/// children it starts do not see it either.
#[test]
fn the_passphrase_from_the_environment_does_not_reach_the_editor() {
    let machine = Machine::new();
    let id = machine.a_project_with_an_item();
    let seen = machine.home.join("child.env");
    let editor = machine.editor(&seen);
    let out = machine
        .command(&["comment", &id, "--editor", editor.to_str().unwrap()])
        .env("JOY_PASSPHRASE", PASSPHRASE)
        .output()
        .expect("joy runs");
    assert!(out.status.success(), "{}", text(&out));
    let env = std::fs::read_to_string(&seen).expect("the editor ran");
    assert!(!env.contains("JOY_PASSPHRASE"), "{env}");
    assert!(!env.contains(PASSPHRASE), "{env}");
}
