// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A joy a test starts never reaches the operating system's credential store
//! (not yet on Windows): the session bus it is given answers nobody
//! (`joy_test_env::NO_SESSION_BUS`), so a token given to a plugin goes into the
//! file only the person reads.

use std::io::Write;
use std::process::Stdio;

use joy_forge_fake::{FakeForge, Reply};

const TOKEN: &str = "ghp_kept_off_the_keychain";

#[test]
#[cfg_attr(
    windows,
    ignore = "nothing keeps a started joy off the Windows credential manager yet"
)]
fn a_token_goes_into_the_file_and_never_into_the_keychain() {
    let fake = FakeForge::start(|call| {
        if call.authorization() != Some(&format!("Bearer {TOKEN}")) {
            return Reply::json(401, r#"{"message":"Bad credentials"}"#);
        }
        match call.path.as_str() {
            "/api/v3/user" => Reply::json(200, r#"{"login":"scotty","id":7}"#)
                .with_header("X-OAuth-Scopes", "repo, user:email"),
            _ => Reply::not_found(),
        }
    });
    let home = tempfile::tempdir().expect("a sandbox");
    let state = home.path().join("state");

    let mut child = joy_test_env::command(crate::product::bin("joy"))
        .args(["github", "login", "--token-stdin", "--server", &fake.base()])
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_STATE_HOME", &state)
        .env("JOY_PLUGINS_ALLOWED", "github")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("joy");
    let mut stdin = child.stdin.take().expect("joy's stdin");
    writeln!(stdin, "{TOKEN}").unwrap();
    drop(stdin);
    let output = child.wait_with_output().expect("joy's end");

    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{said}");
    assert!(said.contains("as scotty"), "{said}");
    let kept = std::fs::read_to_string(state.join("joy/plugins/credentials.json"))
        .expect("the file took the token");
    assert!(kept.contains(TOKEN), "the file holds the token");
}
