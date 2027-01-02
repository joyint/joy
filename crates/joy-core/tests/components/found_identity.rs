// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `found_identity`: what this machine offers as an identity for a project,
//! read from git config and from the plugin of its remote. ONE test in its own
//! process: HOME, libgit2's config paths and the registered plugins are process
//! state. Unix only: the home directory is HOME there.

#![cfg(unix)]

use std::path::Path;

use joy_core::identity::{found_identity, FoundForge, FoundIdentity};
use joy_core::init::{init, InitOptions};

use crate::remote_plugin;

fn a_machine_without_a_git_identity() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", home.path());
    std::env::set_var("XDG_CONFIG_HOME", home.path().join(".config"));
    std::env::set_var("XDG_STATE_HOME", home.path().join(".state"));
    std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    std::env::set_current_dir(home.path()).unwrap();
    joy_core::vcs::forge::user_email();
    unsafe {
        for level in [
            git2::ConfigLevel::Global,
            git2::ConfigLevel::XDG,
            git2::ConfigLevel::ProgramData,
        ] {
            git2::opts::set_search_path(level, home.path().to_str().unwrap()).unwrap();
        }
    }
    assert_eq!(joy_core::vcs::forge::user_email(), None);
    home
}

fn git_config_says_globally(home: &Path, email: &str) {
    std::fs::write(
        home.join(".gitconfig"),
        format!("[user]\n\temail = {email}\n\tname = Somebody\n"),
    )
    .unwrap();
}

fn github(login: Option<&str>) -> Option<FoundForge> {
    Some(FoundForge {
        name: "GitHub".into(),
        plugin: "github".into(),
        login: login.map(str::to_string),
    })
}

#[test]
fn what_this_machine_offers_with_and_without_git_and_forge() {
    let home = a_machine_without_a_git_identity();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init(InitOptions {
        name: Some("Found".into()),
        acronym: Some("FO".into()),
        user: Some("a@b.c".to_string()),
        ..InitOptions::new(root.to_path_buf())
    })
    .unwrap();
    let project = joy_core::store::load_project(root).unwrap();

    assert_eq!(found_identity(root, &project), FoundIdentity::default());

    git_config_says_globally(home.path(), "eve@example.com");
    assert_eq!(
        found_identity(root, &project),
        FoundIdentity {
            addresses: vec!["eve@example.com".into()],
            forge: None,
        }
    );

    // A forge account with addresses: git first, then the forge's own, the
    // duplicate only once.
    git2::Repository::open(root)
        .unwrap()
        .remote("origin", "git@github.example.com:o/r.git")
        .unwrap();
    remote_plugin::signed_in("eve", &["Eve@example.com", "eve@work.example"]);
    assert_eq!(
        found_identity(root, &project),
        FoundIdentity {
            addresses: vec!["eve@example.com".into(), "eve@work.example".into()],
            forge: github(Some("eve")),
        }
    );

    std::fs::remove_file(home.path().join(".gitconfig")).unwrap();
    remote_plugin::signed_in("eve", &[]);
    assert_eq!(
        found_identity(root, &project),
        FoundIdentity {
            addresses: vec![],
            forge: github(Some("eve")),
        }
    );

    remote_plugin::signed_out();
    assert_eq!(
        found_identity(root, &project),
        FoundIdentity {
            addresses: vec![],
            forge: github(None),
        }
    );
}
