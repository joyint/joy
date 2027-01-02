// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use joy_core::plugins::remote::Access;
use joy_forge_fake::{Call, FakeForge, Reply};
use serde_json::json;

use crate::desk::{asking, enter, Desk};

fn answer(call: &Call) -> Reply {
    let path = call.path.split('?').next().unwrap_or_default();
    let ok = |body: serde_json::Value| Reply::json(200, body.to_string());
    if path == "/login/oauth/access_token" {
        let whole = ["code=c%2F1", "code_verifier=", "client_id=app"];
        return match whole.iter().all(|part| call.body.contains(part)) {
            true => ok(json!({
                "access_token": "t1",
                "refresh_token": "r1",
                "expires_in": 3600,
            })),
            false => Reply::json(400, r#"{"error":"invalid_request"}"#),
        };
    }
    if path == "/api/v1/version" {
        return ok(json!({ "version": "1.26.0" }));
    }
    if call.authorization() != Some("Bearer t1") {
        return Reply::json(401, r#"{"message":"token is required"}"#);
    }
    match path {
        "/api/v1/user" => ok(json!({ "id": 7, "login": "anna" })),
        "/api/v1/repos/acme/api" => ok(json!({ "permissions": { "push": true } })),
        "/api/v1/repos/acme/api/branch_protections" => ok(json!([{ "rule_name": "release/*" }])),
        "/api/v1/user/repos" => Reply::json(
            403,
            r#"{"message":"token does not have at least one of required scope(s), required=[read:user], token scope=read:repository"}"#,
        ),
        _ => Reply::not_found(),
    }
}

#[test]
fn a_browser_signs_in_and_the_token_reaches_the_repository() {
    let desk = Desk::new();
    let forge = FakeForge::start(answer);
    enter("gitea", &forge.base(), &[("client-id", "app")]);

    let said = desk.run("gitea", "login", &[("server", &forge.base())]);

    assert!(said.unwrap().contains("as anna"));
    let opened = desk.anna.opened.lock().unwrap().join("\n");
    for part in [
        "/login/oauth/authorize?",
        "code_challenge_method=S256",
        "state=state-1",
        "scope=read%3Auser%20write%3Arepository",
    ] {
        assert!(opened.contains(part), "{part} in {opened}");
    }
    let url = format!("{}/acme/api.git", forge.base());
    let gitea = desk.plugin("gitea");
    let credential = gitea
        .credential(&url, Access::Write, false, &asking())
        .unwrap();
    assert_eq!(credential.secret, "t1");
    assert!(credential.ttl_s <= 300);
    let repositories = gitea.repositories().unwrap();
    assert_eq!(
        repositories.protected_branches(&url, &asking()).unwrap(),
        ["release/*"]
    );
    let refused = repositories
        .search(&forge.base(), None, None, &asking())
        .unwrap_err();
    assert!(refused.to_string().contains("read:user"), "{refused}");
}

#[test]
fn only_codeberg_is_known_without_asking_and_an_allowed_plugin_finds_a_gitea() {
    let desk = Desk::new();
    let forge = FakeForge::start(answer);
    let gitea = desk.plugin("gitea");
    assert!(gitea.handles("git@codeberg.org:acme/api.git", &asking()));
    let url = format!("{}/acme/api.git", forge.base());
    assert!(!gitea.handles(&url, &asking()));
    for id in ["gitea", "gitlab", "github"] {
        desk.allow(id);
    }
    assert!(gitea.handles(&url, &asking()));
    assert!(!desk.plugin("gitlab").handles(&url, &asking()));
    assert!(!desk.plugin("github").handles(&url, &asking()));
}

#[test]
fn a_sign_in_asks_for_what_it_is_for() {
    let desk = Desk::new();
    let forge = FakeForge::start(answer);
    enter("gitea", &forge.base(), &[("client-id", "app")]);
    let asked = |access: &str| {
        let args = [("server", forge.base()), ("for", access.to_string())];
        let args = args.each_ref().map(|(name, value)| (*name, value.as_str()));
        desk.run("gitea", "login", &args).unwrap();
        let opened = desk.anna.opened.lock().unwrap().pop().unwrap();
        let scope = opened
            .split(['?', '&'])
            .find_map(|part| part.strip_prefix("scope="));
        scope.unwrap().replace("%3A", ":").replace("%20", " ")
    };
    assert_eq!(asked("read"), "read:user read:repository");
    assert_eq!(asked("write"), "read:user write:repository");
    assert_eq!(asked("release"), "read:user write:repository");
    assert_eq!(asked("create"), "write:user write:repository");

    let args = [("server", forge.base()), ("for", "admin".into())];
    let args = args.each_ref().map(|(name, value)| (*name, value.as_str()));
    let refused = desk.run("gitea", "login", &args).unwrap_err();
    assert!(refused.to_string().contains("admin"), "{refused}");

    enter(
        "gitea",
        &forge.base(),
        &[("client-id", "app"), ("scopes", "read:repository")],
    );
    assert_eq!(asked("create"), "read:repository");
}
