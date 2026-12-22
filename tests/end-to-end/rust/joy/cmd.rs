// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

#[test]
fn cli_tests() {
    trycmd::TestCases::new()
        .register_bin("joy", crate::product::bin("joy"))
        .case("rust/joy/cmd/*.toml");
}

#[test]
fn version_matches_cargo_toml() {
    let output = joy_test_env::command(crate::product::bin("joy"))
        .arg("--version")
        .output()
        .expect("failed to run joy --version");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let expected = format!("joy {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(
        stdout, expected,
        "joy --version must match Cargo.toml version"
    );
}
