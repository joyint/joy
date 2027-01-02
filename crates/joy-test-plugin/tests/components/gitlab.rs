// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use joy_core::plugins::remote::{Access, Release};
use joy_core::plugins::Error;
use joy_forge_fake::{Call, FakeForge, Reply};
use serde_json::json;

use crate::desk::{asking, enter, Desk};

/// A GitLab with two accounts; only `ben` may write to the project.
fn answer(call: &Call) -> Reply {
    let path = call.path.split('?').next().unwrap_or_default();
    let (who, id) = match call.authorization() {
        Some("Bearer glpat-anna") => ("anna", 7),
        Some("Bearer glpat-ben") => ("ben", 8),
        _ => return Reply::json(401, r#"{"message":"401 Unauthorized"}"#),
    };
    let level = if who == "ben" { 30 } else { 20 };
    let ok = |body: serde_json::Value| Reply::json(200, body.to_string());
    match path {
        "/api/v4/user" => ok(json!({
            "id": id,
            "username": who,
            "email": format!("{who}@example.com"),
            "confirmed_at": "2026-01-01T00:00:00Z",
        })),
        "/api/v4/user/emails" => ok(json!([])),
        "/api/v4/projects/acme%2Ftools%2Fapi" => ok(json!({
            "default_branch": "main",
            "permissions": { "project_access": { "access_level": level } },
        })),
        "/api/v4/projects/acme%2Ftools%2Fapi/protected_branches" => {
            ok(json!([{ "name": "main" }, { "name": "release/*" }]))
        }
        _ => Reply::not_found(),
    }
}

fn sign_in(desk: &Desk, forge: &FakeForge, token: &str) {
    *desk.anna.token.lock().unwrap() = Some(token.into());
    desk.run("gitlab", "login", &[("server", &forge.base())])
        .unwrap();
}

#[test]
fn the_account_that_reaches_the_project_answers_unless_one_is_chosen() {
    let desk = Desk::new();
    let forge = FakeForge::start(answer);
    enter("gitlab", &forge.base(), &[]);
    sign_in(&desk, &forge, "glpat-ben");
    sign_in(&desk, &forge, "glpat-anna");
    let url = format!("{}/acme/tools/api.git", forge.base());
    let gitlab = desk.plugin("gitlab");
    let secret = |access, account: Option<&str>| {
        let asking = asking().with_account(account.map(str::to_string));
        let credential = gitlab.credential(&url, access, false, &asking).unwrap();
        assert_eq!(credential.username, "oauth2");
        credential.secret
    };
    assert_eq!(secret(Access::Read, None), "glpat-anna");
    assert_eq!(secret(Access::Write, None), "glpat-ben");
    assert_eq!(secret(Access::Read, Some("8")), "glpat-ben");

    let refused = desk.run("gitlab", "logout", &[("server", &forge.base())]);
    assert!(refused.unwrap_err().to_string().contains("anna, ben"));
    let args = [("server", forge.base()), ("account", "anna".into())];
    let args = args.each_ref().map(|(name, value)| (*name, value.as_str()));
    desk.run("gitlab", "logout", &args).unwrap();
    assert_eq!(secret(Access::Read, None), "glpat-ben");
}

#[test]
fn a_protected_branch_is_not_writable_for_a_developer() {
    let desk = Desk::new();
    let forge = FakeForge::start(answer);
    enter("gitlab", &forge.base(), &[]);
    sign_in(&desk, &forge, "glpat-ben");
    let url = format!("{}/acme/tools/api.git", forge.base());
    let gitlab = desk.plugin("gitlab");
    let repositories = gitlab.repositories().unwrap();
    assert!(!repositories.inspect(&url, &asking()).unwrap().writable);
    assert_eq!(
        repositories.protected_branches(&url, &asking()).unwrap(),
        ["main", "release/*"]
    );
}

#[test]
fn a_server_without_releases_says_so() {
    let desk = Desk::new();
    let forge = FakeForge::start(answer);
    enter("gitlab", &forge.base(), &[]);
    sign_in(&desk, &forge, "glpat-ben");
    let url = format!("{}/acme/tools/api.git", forge.base());
    let release = Release {
        tag: "v1".into(),
        ..Release::default()
    };
    let answer = desk
        .plugin("gitlab")
        .publish_release(&url, &release, &asking());
    assert!(matches!(answer, Err(Error::Unavailable(_))), "{answer:?}");
}

#[test]
fn signing_out_takes_the_token_back_at_the_server() {
    let desk = Desk::new();
    let forge = FakeForge::start(|call| match call.path.as_str() {
        "/oauth/authorize_device" => Reply::json(
            200,
            json!({
                "device_code": "d1",
                "user_code": "ABCD-1234",
                "verification_uri": "https://git.example.com/oauth/device",
                "expires_in": 300,
                "interval": 1,
            })
            .to_string(),
        ),
        "/oauth/token" => Reply::json(
            200,
            json!({ "access_token": "glpat-anna", "scope": "api" }).to_string(),
        ),
        "/oauth/revoke" => Reply::json(200, "{}"),
        _ => answer(call),
    });
    enter("gitlab", &forge.base(), &[("client-id", "app")]);
    let args = [("server", forge.base())];
    let args = args.each_ref().map(|(name, value)| (*name, value.as_str()));
    desk.run("gitlab", "login", &args).unwrap();
    assert!(!forge.saw("POST", "/oauth/revoke"));

    desk.run("gitlab", "logout", &args).unwrap();

    let calls = forge.calls();
    let revoked = calls.iter().find(|call| call.path == "/oauth/revoke");
    assert!(revoked.unwrap().body.contains("token=glpat-anna"));
}
