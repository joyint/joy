// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `isolate!` runs when the binary loads; this binary's one case only looks, so
//! what it finds was done before it ran. It runs on every system joy builds
//! for, which checks the loader's section name.

#[test]
fn the_process_was_swept_before_the_first_case_ran() {
    let entry = keyring::Entry::new("joy-test-env", "probe").expect("an entry");
    assert!(
        matches!(
            entry.get_password(),
            Err(keyring::Error::NoStorageAccess(_))
        ),
        "the loader ran isolate! ahead of main, and the process meets no credential store"
    );
    assert!(
        joy_test_env::inherited_state().is_empty(),
        "nothing of the person's shell is left: {:?}",
        joy_test_env::inherited_state()
    );
    let path = std::env::var_os("PATH").expect("a PATH");
    assert_eq!(
        std::env::split_paths(&path).next().as_deref(),
        Some(joy_test_env::forge_cli_dir()),
        "the forge CLI stand-ins come first"
    );
}
