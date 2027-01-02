// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use std::sync::{Arc, Mutex};

use base64ct::{Base64UrlUnpadded, Encoding};
use joy_core::host::HostKind;
use joy_core::plugins::files::PluginFiles;
use joy_core::plugins::remote::{Access, Asking, NewRepository, Release};
use joy_core::plugins::Error;
use joy_forge_fake::{Call, FakeForge, Reply};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::desk::{asking, enter, Desk};

/// An Enterprise Server with one account. `good` is the token it accepts and
/// `refresh` the refresh token, each replaced when it is spent.
#[derive(Default)]
pub struct Server {
    pub good: Mutex<String>,
    pub refresh: Mutex<String>,
    scopes: Mutex<String>,
    renewals: Mutex<u32>,
    down: Mutex<bool>,
    polls: Mutex<u32>,
    /// How the person's code ends instead of a sign-in.
    ends: Mutex<Option<&'static str>>,
    /// How many seconds the first token is good for.
    lasts: Mutex<u32>,
}

impl Server {
    pub fn start(good: &str) -> (Arc<Server>, FakeForge) {
        let server = Arc::new(Server {
            good: Mutex::new(good.into()),
            scopes: Mutex::new("repo, user:email".into()),
            lasts: Mutex::new(28800),
            ..Server::default()
        });
        let answers = server.clone();
        let forge = FakeForge::start(move |call| answers.answer(call));
        (server, forge)
    }

    fn answer(&self, call: &Call) -> Reply {
        if *self.down.lock().unwrap() {
            return Reply::hang_up();
        }
        let path = call.path.split('?').next().unwrap_or_default();
        match path {
            "/login/device/code" => {
                return Reply::json(
                    200,
                    json!({
                        "device_code": "d1",
                        "user_code": "ABCD-1234",
                        "verification_uri": "https://git.example.com/login/device",
                        "expires_in": 900,
                        "interval": 1,
                    })
                    .to_string(),
                )
            }
            "/login/oauth/access_token" => return self.token(call),
            "/api/v3/meta" => {
                return Reply::json(200, "{}").with_header("X-GitHub-Enterprise-Version", "3.20")
            }
            _ => {}
        }
        let good = format!("Bearer {}", self.good.lock().unwrap());
        if call.authorization() != Some(good.as_str()) {
            return Reply::json(401, r#"{"message":"Bad credentials"}"#);
        }
        let scopes = self.scopes.lock().unwrap().clone();
        let ok =
            |body: Value| Reply::json(200, body.to_string()).with_header("X-OAuth-Scopes", &scopes);
        let Some(path) = path.strip_prefix("/api/v3") else {
            return Reply::not_found();
        };
        match (call.method.as_str(), path) {
            ("GET", "/user") => ok(json!({ "id": 7, "login": "anna", "name": "Anna" })),
            ("GET", "/user/emails") => ok(json!([
                { "email": "open@example.com", "primary": false, "verified": false },
                { "email": "anna@example.com", "primary": true, "verified": true },
            ])),
            ("GET", "/repos/acme/api") => ok(json!({
                "full_name": "acme/api",
                "default_branch": "main",
                "size": 2,
                "permissions": { "push": true },
            })),
            ("GET", "/repos/acme/api/branches") => ok(json!([{ "name": "main" }])),
            ("GET", "/repos/acme/api/contents/.joy/project.yaml") => Reply::text(200, "name: API"),
            ("GET", "/repos/acme/api/git/trees/HEAD") => ok(json!({
                "truncated": false,
                "tree": [
                    { "path": "src", "type": "tree" },
                    { "path": "src/main.rs", "type": "blob" },
                ],
            })),
            ("GET", "/user/repos") => {
                let first = call.path.contains("&page=1&");
                let count = if first { 100 } else { 1 };
                let one = |n: usize| {
                    json!({
                        "full_name": format!("acme/part-{n}"),
                        "clone_url": format!("https://git.example.com/acme/part-{n}.git"),
                        "private": true,
                        "permissions": { "push": n != 1 },
                    })
                };
                ok(Value::Array((0..count).map(one).collect()))
            }
            ("POST", "/user/repos") => {
                let body = call.json().unwrap();
                ok(json!({
                    "full_name": format!("anna/{}", body["name"].as_str().unwrap()),
                    "clone_url": "https://git.example.com/anna/new.git",
                    "private": body["private"],
                    "permissions": { "push": true },
                }))
            }
            ("POST", "/repos/acme/api/releases") => {
                ok(json!({ "html_url": "https://git.example.com/acme/api/releases/v1" }))
            }
            _ => Reply::not_found(),
        }
    }

    fn token(&self, call: &Call) -> Reply {
        let granted = |access: &str, lasts: u32| {
            Reply::json(
                200,
                json!({
                    "access_token": access,
                    "refresh_token": format!("{access}-refresh"),
                    "expires_in": lasts,
                    "scope": "repo,user:email",
                })
                .to_string(),
            )
        };
        if call.body.contains("grant_type=refresh_token") {
            *self.renewals.lock().unwrap() += 1;
            let refresh = self.refresh.lock().unwrap().clone();
            if refresh.is_empty() || !call.body.contains(&refresh) {
                return Reply::json(200, r#"{"error":"bad_refresh_token"}"#);
            }
            *self.good.lock().unwrap() = "gho_2".into();
            *self.refresh.lock().unwrap() = "gho_2-refresh".into();
            return granted("gho_2", 28800);
        }
        if call.body.contains("grant_type=authorization_code") {
            return match call.body.contains("code=c%2F2") {
                true => {
                    *self.good.lock().unwrap() = "gho_1".into();
                    granted("gho_1", 28800)
                }
                false => Reply::json(200, r#"{"error":"bad_verification_code"}"#),
            };
        }
        let mut polls = self.polls.lock().unwrap();
        *polls += 1;
        if let Some(word) = *self.ends.lock().unwrap() {
            return Reply::json(200, json!({ "error": word }).to_string());
        }
        match *polls {
            1 => Reply::json(200, r#"{"error":"authorization_pending"}"#),
            2 => Reply::hang_up(),
            _ => {
                *self.good.lock().unwrap() = "gho_1".into();
                *self.refresh.lock().unwrap() = "gho_1-refresh".into();
                granted("gho_1", *self.lasts.lock().unwrap())
            }
        }
    }
}

/// Signed in with a token entered by hand.
pub fn signed_in(desk: &Desk, forge: &FakeForge, token: &str) -> String {
    enter("github", &forge.base(), &[]);
    *desk.anna.token.lock().unwrap() = Some(token.into());
    desk.run("github", "login", &[("server", &forge.base())])
        .unwrap()
}

#[test]
fn a_sign_in_answers_its_state_its_login_its_source_and_where_it_is_kept() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    let said: serde_json::Value =
        serde_json::from_str(&signed_in(&desk, &forge, "ghp_1")).unwrap();
    let values: Vec<(String, String)> = said["children"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|node| node["kind"] == "value")
        .map(|node| {
            let text = |name: &str| node[name].as_str().unwrap_or_default().to_string();
            (text("label"), text("value"))
        })
        .collect();
    let values: Vec<(&str, &str)> = values
        .iter()
        .map(|(label, value)| (label.as_str(), value.as_str()))
        .collect();
    assert_eq!(
        values,
        [
            ("State", "signed-in"),
            ("Login", "anna"),
            ("Source", "token"),
            ("Stored in", "joy"),
        ]
    );
}

pub fn remote(forge: &FakeForge) -> String {
    format!("{}/acme/api.git", forge.base())
}

#[test]
fn a_code_to_type_signs_in_and_the_token_is_renewed_when_it_was_refused() {
    let desk = Desk::new();
    let (server, forge) = Server::start("");
    enter("github", &forge.base(), &[("client-id", "app")]);

    let said = desk.run("github", "login", &[("server", &forge.base())]);

    assert!(said.unwrap().contains("as anna"));
    let shown = desk.anna.shown.lock().unwrap().join("\n");
    assert!(shown.contains("ABCD-1234"), "{shown}");
    let github = desk.plugin("github");
    let first = github
        .credential(&remote(&forge), Access::Write, false, &asking())
        .unwrap();
    assert_eq!(
        (first.username.as_str(), first.secret.as_str()),
        ("x-access-token", "gho_1")
    );
    assert!(first.proven);
    assert_eq!(*server.renewals.lock().unwrap(), 0, "only on demand");

    *server.good.lock().unwrap() = "gho_2".into();
    let second = github
        .credential(&remote(&forge), Access::Write, true, &asking())
        .unwrap();
    assert_eq!(second.secret, "gho_2");
    assert_eq!(*server.renewals.lock().unwrap(), 1);
}

/// The value of one part of a query or a form.
fn part<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.split(['?', '&'])
        .filter_map(|part| part.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

#[test]
fn a_host_signs_in_in_two_steps() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("");
    let base = forge.base();
    enter("github", &base, &[("client-id", "app")]);
    let login = |more: &[(&str, &str)]| {
        let args = [&[("server", base.as_str())], more].concat();
        desk.run("github", "login", &args)
    };
    let accounts = || desk.plugin("github").accounts(&base, &asking()).unwrap();
    let token_calls = || {
        let mut calls = forge.calls();
        calls.retain(|call| call.path == "/login/oauth/access_token");
        calls
    };

    login(&[("start", "true"), ("suggest", "anna"), ("choose", "true")]).unwrap();

    assert!(!forge.saw("POST", "/login/device/code"));
    assert!(token_calls().is_empty() && accounts().is_empty());
    let opened = desk.anna.opened.lock().unwrap().pop().unwrap();
    assert!(opened.starts_with(&format!("{base}/login/oauth/authorize?")));
    assert_eq!(part(&opened, "login"), Some("anna"));
    assert_eq!(part(&opened, "prompt"), Some("select_account"));
    assert_eq!(part(&opened, "state"), Some("state-1"));

    let returned = [("returned", "state=state-1&code=c%2F2")];
    assert!(login(&returned).unwrap().contains("as anna"));

    let calls = token_calls();
    assert_eq!(calls.len(), 1);
    let verifier = part(&calls[0].body, "code_verifier").unwrap();
    let challenge = Base64UrlUnpadded::encode_string(&Sha256::digest(verifier));
    assert_eq!(part(&opened, "code_challenge"), Some(challenge.as_str()));
    assert_eq!(
        part(&calls[0].body, "redirect_uri"),
        part(&opened, "redirect_uri")
    );
    let signed_in = accounts();
    assert_eq!(signed_in.len(), 1);
    assert_eq!(signed_in[0].login, "anna");
    assert_eq!(signed_in[0].held_by.as_deref(), Some("joy"));
    assert!(desk.anna.opened.lock().unwrap().is_empty());

    let refused = login(&returned).unwrap_err().to_string();
    assert!(refused.contains("is waiting"), "{refused}");
    assert_eq!(token_calls().len(), 1);

    login(&[("start", "true"), ("suggest", "anna"), ("choose", "false")]).unwrap();
    let opened = desk.anna.opened.lock().unwrap().pop().unwrap();
    assert_eq!(part(&opened, "login"), Some("anna"));
    assert_eq!(part(&opened, "prompt"), None);
    let refused = login(&[("returned", "state=state-1&error=access_denied")]);
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("was refused there"), "{refused}");
    assert!(login(&returned).is_err());
    assert_eq!(token_calls().len(), 1);
}

#[test]
fn a_refused_renewal_needs_a_sign_in_and_an_unreachable_server_does_not() {
    let desk = Desk::new();
    let (server, forge) = Server::start("");
    enter("github", &forge.base(), &[("client-id", "app")]);
    desk.run("github", "login", &[("server", &forge.base())])
        .unwrap();
    let github = desk.plugin("github");
    let renewed = || {
        github
            .credential(&remote(&forge), Access::Read, true, &asking())
            .map(|credential| credential.secret)
            .map_err(|refusal| refusal.reason)
    };

    *server.down.lock().unwrap() = true;
    assert_eq!(renewed(), Err("offline".into()));

    *server.down.lock().unwrap() = false;
    *server.good.lock().unwrap() = "another".into();
    *server.refresh.lock().unwrap() = "another".into();
    assert_eq!(renewed(), Err("no-sign-in".into()));
    let asked = *server.renewals.lock().unwrap();
    assert_eq!(renewed(), Err("no-sign-in".into()));
    assert_eq!(
        *server.renewals.lock().unwrap(),
        asked,
        "a spent refresh token is not tried again"
    );
}

#[test]
fn the_account_is_known_by_its_id_and_its_verified_addresses() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    let said = signed_in(&desk, &forge, "ghp_1");
    assert!(said.contains("as anna"), "{said}");

    let github = desk.plugin("github");
    let account = github.account(&remote(&forge), &asking()).unwrap();
    assert_eq!((account.id.as_str(), account.login.as_str()), ("7", "anna"));
    assert_eq!(account.verified_addresses(), ["anna@example.com"]);

    let listed = github.accounts(&forge.base(), &asking()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "7");
    assert_eq!(listed[0].held_by.as_deref(), Some("joy"));

    let keys = [
        "7+old-name@users.noreply.127.0.0.1",
        "8+anna@users.noreply.127.0.0.1",
        "ANNA@example.com",
        "open@example.com",
    ]
    .map(String::from);
    assert_eq!(
        github.own_keys(&remote(&forge), &keys, &asking()),
        [keys[0].clone(), keys[2].clone()]
    );
}

#[test]
fn signing_out_ends_it_and_a_server_nobody_knows_is_told_apart_by_asking() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    let github = desk.plugin("github");
    signed_in(&desk, &forge, "ghp_1");
    assert!(github.handles(&remote(&forge), &asking()));

    let said = desk.run("github", "logout", &[("server", &forge.base())]);
    assert!(said.unwrap().contains("Signed out of"));
    let refusal = github
        .credential(&remote(&forge), Access::Read, false, &asking())
        .unwrap_err();
    assert_eq!(refusal.reason, "no-sign-in");
    let again = desk.run("github", "logout", &[("server", &forge.base())]);
    assert!(again.unwrap().contains("Nobody is signed in"));

    let (_other, unlisted) = Server::start("x");
    assert!(github.handles(&remote(&unlisted), &asking()));
    let elsewhere = FakeForge::start(|_| Reply::not_found());
    assert!(!github.handles(&remote(&elsewhere), &asking()));
}

#[test]
fn a_repository_is_read_without_cloning_it() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    signed_in(&desk, &forge, "ghp_1");
    let github = desk.plugin("github");
    let (repositories, url) = (github.repositories().unwrap(), remote(&forge));

    let details = repositories.inspect(&url, &asking()).unwrap();
    assert!(details.visible && details.writable);
    assert_eq!(details.default_branch.as_deref(), Some("main"));
    assert_eq!(details.size_bytes, Some(2048));
    let read = |path| repositories.read_file(&url, path, &asking()).unwrap();
    assert_eq!(read(".joy/project.yaml").as_deref(), Some("name: API"));
    assert_eq!(read("missing"), None);
    let files = repositories.list_files(&url, &asking()).unwrap();
    assert_eq!(files.paths, ["src/main.rs"]);
    assert_eq!(
        repositories.protected_branches(&url, &asking()).unwrap(),
        ["main"]
    );
    let hidden = format!("{}/acme/hidden.git", forge.base());
    assert!(!repositories.inspect(&hidden, &asking()).unwrap().visible);
    let protected = repositories.protected_branches(&hidden, &asking());
    assert!(
        matches!(protected, Err(Error::NotFound(_))),
        "{protected:?}"
    );
    assert_eq!(
        github.web_url(&url, &asking()),
        Some(format!("{}/acme/api", forge.base()))
    );
}

#[test]
fn the_repositories_of_an_account_come_in_pages() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    signed_in(&desk, &forge, "ghp_1");
    let github = desk.plugin("github");
    let repositories = github.repositories().unwrap();
    let search = |query, page| {
        repositories
            .search(&forge.base(), query, page, &asking())
            .unwrap()
    };
    let first = search(None, None);
    assert_eq!(first.repositories.len(), 100);
    assert!(first.repositories[1].read_only);
    let second = search(None, first.next.as_deref());
    assert_eq!((second.repositories.len(), second.next), (1, None));
    let found = search(Some("ACME 42"), None).repositories;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "acme/part-42");
}

#[test]
fn creating_says_what_the_sign_in_lacks() {
    let desk = Desk::new();
    let (server, forge) = Server::start("ghp_1");
    *server.scopes.lock().unwrap() = "public_repo".into();
    signed_in(&desk, &forge, "ghp_1");
    let github = desk.plugin("github");
    let repositories = github.repositories().unwrap();
    let new = |private| NewRepository {
        name: "new".into(),
        owner: None,
        private,
    };

    let refused = repositories
        .create(&forge.base(), &new(true), &asking())
        .unwrap_err();
    assert_eq!(refused.needed, ["repo"]);
    assert_eq!(refused.have, ["public_repo"]);
    assert!(!forge.saw("POST", "/api/v3/user/repos"));

    let created = repositories
        .create(&forge.base(), &new(false), &asking())
        .unwrap();
    assert_eq!(created.title, "anna/new");
    assert!(repositories.may_create(&forge.base(), &asking()));
}

#[test]
fn a_release_answers_its_page_and_a_failure_names_the_tag() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    signed_in(&desk, &forge, "ghp_1");
    let github = desk.plugin("github");
    let release = Release {
        tag: "v1".into(),
        title: "One".into(),
        notes: "First.".into(),
    };
    assert_eq!(
        github
            .publish_release(&remote(&forge), &release, &asking())
            .unwrap()
            .as_deref(),
        Some("https://git.example.com/acme/api/releases/v1")
    );
    let missing = format!("{}/acme/none.git", forge.base());
    let refused = github.publish_release(&missing, &release, &asking());
    assert!(matches!(&refused, Err(Error::NotFound(_))), "{refused:?}");
}

#[test]
fn a_server_whose_api_has_its_own_address_is_reached_there() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    let address = "https://git.example.com";
    let api = format!("{}/api/v3", forge.base());
    enter("github", address, &[("api-address", &api)]);
    *desk.anna.token.lock().unwrap() = Some("ghp_1".into());

    let said = desk.run("github", "login", &[("server", address)]);

    assert!(said.unwrap().contains("as anna"));
    let credential = desk.plugin("github").credential(
        "git@git.example.com:acme/api.git",
        Access::Write,
        false,
        &asking(),
    );
    assert_eq!(credential.unwrap().secret, "ghp_1");
}

#[test]
fn a_token_from_stdin_signs_in_without_a_person() {
    let desk = Desk::new();
    let (server, forge) = Server::start("ghp_1");
    enter("github", &forge.base(), &[("client-id", "app")]);
    desk.allow("github");
    let alone = asking().with_host(HostKind::Background);
    let login = |asking: &Asking, token: Option<&str>| {
        let base = forge.base();
        let mut args = vec![("server", base.as_str())];
        args.extend(token.map(|token| ("token-stdin", token)));
        desk.run_with(asking, "github", "login", &args)
    };

    let refused = login(&alone, None).unwrap_err().to_string();
    assert!(refused.contains("--token-stdin"), "{refused}");
    let refused = login(&alone, Some("wrong")).unwrap_err().to_string();
    assert!(
        refused.contains("GitHub did not accept this token"),
        "{refused}"
    );
    *server.down.lock().unwrap() = true;
    let refused = login(&alone, Some("ghp_1")).unwrap_err().to_string();
    assert!(refused.contains("neither checked nor stored"), "{refused}");
    *server.down.lock().unwrap() = false;
    let delegated = asking().with_host(HostKind::Delegated);
    assert!(login(&delegated, Some("ghp_1")).is_err());
    assert!(desk
        .plugin("github")
        .accounts(&forge.base(), &asking())
        .unwrap()
        .is_empty());

    assert!(login(&alone, Some("ghp_1")).unwrap().contains("as anna"));
    assert!(!forge.saw("POST", "/login/device/code"));
    let credential = desk
        .plugin("github")
        .credential(&remote(&forge), Access::Write, false, &asking())
        .unwrap();
    assert_eq!(credential.secret, "ghp_1");
}

#[test]
fn signing_out_needs_a_server_or_all_of_them() {
    let desk = Desk::new();
    let (_one, first) = Server::start("ghp_1");
    let (_two, second) = Server::start("ghp_2");
    signed_in(&desk, &first, "ghp_1");
    signed_in(&desk, &second, "ghp_2");
    let github = desk.plugin("github");
    let signed_in = |forge: &FakeForge| {
        !github
            .accounts(&forge.base(), &asking())
            .unwrap()
            .is_empty()
    };

    let refused = desk.run("github", "logout", &[]).unwrap_err().to_string();
    assert!(
        refused.contains("--server") && refused.contains("--all"),
        "{refused}"
    );
    let both = [("server", first.base()), ("all", "true".into())];
    let both = both.each_ref().map(|(name, value)| (*name, value.as_str()));
    assert!(desk.run("github", "logout", &both).is_err());
    assert!(signed_in(&first) && signed_in(&second));

    let said = desk.run("github", "logout", &[("all", "true")]).unwrap();
    assert_eq!(said.matches("Signed out of").count(), 2, "{said}");
    assert!(!signed_in(&first) && !signed_in(&second));
    let said = desk.run("github", "logout", &[("all", "true")]).unwrap();
    assert!(said.contains("Nobody is signed in to GitHub"), "{said}");
}

#[test]
fn the_accounts_are_listed_by_name_where_only_the_token_was_kept() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    signed_in(&desk, &forge, "ghp_1");
    let list = format!("accounts {}", forge.base());
    PluginFiles::new("github")
        .unwrap()
        .change_local_data(None, &list, None)
        .unwrap();
    std::env::set_var("GH_ENTERPRISE_TOKEN", "ghp_1");

    let shown = desk.run("github", "accounts", &[]).unwrap();

    let shown: Value = serde_json::from_str(&shown).unwrap();
    let logins: Vec<&str> = shown["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[0].as_str().unwrap())
        .collect();
    assert_eq!(logins, ["anna", "anna"], "{shown}");
}

#[test]
fn a_token_variable_counts_for_the_projects_remotes_and_no_stranger() {
    let desk = Desk::new();
    desk.allow("github");
    let (_server, forge) = Server::start("ghp_1");
    std::env::set_var("GH_ENTERPRISE_TOKEN", "ghp_1");
    std::env::set_var("GH_TOKEN", "ghp_public");
    let project = tempfile::tempdir().unwrap();
    let repository = git2::Repository::init(project.path()).unwrap();
    repository.remote("origin", &remote(&forge)).unwrap();
    let github = desk.plugin("github");
    let secret = |asking: &Asking| {
        github
            .credential(&remote(&forge), Access::Write, false, asking)
            .map(|credential| credential.secret)
            .map_err(|refusal| refusal.reason)
    };

    assert_eq!(secret(&asking()), Err("no-sign-in".into()));
    let here = Asking {
        root: Some(project.path().to_path_buf()),
        ..asking()
    };
    assert_eq!(secret(&here), Ok("ghp_1".into()));
}

#[test]
fn a_release_says_what_the_sign_in_lacks() {
    let desk = Desk::new();
    let (server, forge) = Server::start("ghp_1");
    *server.scopes.lock().unwrap() = "public_repo".into();
    signed_in(&desk, &forge, "ghp_1");
    let release = Release {
        tag: "v1".into(),
        ..Release::default()
    };
    let refused = desk
        .plugin("github")
        .publish_release(&remote(&forge), &release, &asking())
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("lacks repo, sign in again with wider access"),
        "{refused}"
    );
    assert!(!forge.saw("POST", "/api/v3/repos/acme/api/releases"));
}

#[test]
fn a_code_that_led_to_nothing_says_why() {
    let desk = Desk::new();
    let (server, forge) = Server::start("");
    enter("github", &forge.base(), &[("client-id", "app")]);
    for (word, said) in [
        ("expired_token", "nobody finished the sign-in"),
        ("access_denied", "was refused there"),
        (
            "device_flow_disabled",
            "refuses the sign-in: device_flow_disabled",
        ),
    ] {
        *server.ends.lock().unwrap() = Some(word);
        let refused = desk.run("github", "login", &[("server", &forge.base())]);
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains(said), "{refused}");
    }
    let accounts = desk.plugin("github").accounts(&forge.base(), &asking());
    assert!(accounts.unwrap().is_empty());
}

#[test]
fn an_ai_uses_the_sign_in_and_neither_renews_nor_ends_it() {
    let desk = Desk::new();
    let (server, forge) = Server::start("");
    enter("github", &forge.base(), &[("client-id", "app")]);
    desk.run("github", "login", &[("server", &forge.base())])
        .unwrap();
    let delegated = asking().with_host(HostKind::Delegated);
    let github = desk.plugin("github");
    let secret = |renew| {
        github
            .credential(&remote(&forge), Access::Write, renew, &delegated)
            .map(|credential| credential.secret)
            .map_err(|refusal| refusal.reason)
    };
    assert_eq!(secret(false), Ok("gho_1".into()));

    *server.good.lock().unwrap() = "gho_2".into();
    assert_eq!(secret(true), Err("no-sign-in".into()));
    assert_eq!(*server.renewals.lock().unwrap(), 0);

    let args = [("server", forge.base())];
    let args = args.each_ref().map(|(name, value)| (*name, value.as_str()));
    let refused = desk.run_with(&delegated, "github", "logout", &args);
    assert!(
        matches!(&refused, Err(Error::Unavailable(_))),
        "{refused:?}"
    );
    let accounts = github.accounts(&forge.base(), &asking()).unwrap();
    assert_eq!(accounts.len(), 1);
}

#[test]
fn two_at_once_renew_the_token_once() {
    let desk = Desk::new();
    let (server, forge) = Server::start("");
    *server.lasts.lock().unwrap() = 30;
    enter("github", &forge.base(), &[("client-id", "app")]);
    desk.run("github", "login", &[("server", &forge.base())])
        .unwrap();
    let github = desk.plugin("github");
    let url = remote(&forge);
    let start = std::sync::Barrier::new(2);
    let secret = || {
        start.wait();
        let credential = github.credential(&url, Access::Write, false, &asking());
        credential.unwrap().secret
    };
    let secrets = std::thread::scope(|scope| {
        [scope.spawn(secret), scope.spawn(secret)].map(|thread| thread.join().unwrap())
    });
    assert_eq!(secrets, ["gho_2", "gho_2"]);
    assert_eq!(*server.renewals.lock().unwrap(), 1);
}

#[test]
fn an_organization_that_has_not_approved_joy_is_told_apart_from_a_missing_repository() {
    let desk = Desk::new();
    let wall = || {
        Reply::json(
            403,
            r#"{"message":"Although you appear to have the correct authorization, the `acme` organization has enabled OAuth App access restrictions."}"#,
        )
    };
    let forge = FakeForge::start(move |call| match call.path.as_str() {
        "/api/v3/user" => Reply::json(200, r#"{"id":7,"login":"anna"}"#)
            .with_header("X-OAuth-Scopes", "repo, user:email"),
        "/api/v3/repos/acme/open" | "/api/v3/orgs/acme" => wall(),
        "/api/v3/orgs/other" => Reply::json(200, "{}"),
        _ => Reply::not_found(),
    });
    signed_in(&desk, &forge, "ghp_1");
    let github = desk.plugin("github");
    let refused = |path: &str| {
        let url = format!("{}/{path}.git", forge.base());
        let refusal = github
            .credential(&url, Access::Read, false, &asking())
            .unwrap_err();
        (refusal.reason, refusal.next_step)
    };
    let page = format!(
        "{}/organizations/acme/settings/oauth_application_policy",
        forge.base()
    );
    for path in ["acme/open", "acme/hidden"] {
        assert_eq!(
            refused(path),
            ("needs-approval".to_string(), Some(page.clone())),
            "{path}"
        );
    }
    for path in ["other/missing", "nobody/missing"] {
        assert_eq!(refused(path), ("no-access".to_string(), None), "{path}");
    }
}

#[cfg(unix)]
#[test]
fn a_sign_in_of_gh_is_named_with_the_command_that_ends_it() {
    use std::os::unix::fs::PermissionsExt;

    let desk = Desk::new();
    let programs = desk.path().join("programs");
    std::fs::create_dir(&programs).unwrap();
    let gh = programs.join("gh");
    let hosts = r#"{"hosts":{"git.example.com":[{"login":"anna","active":true}]}}"#;
    std::fs::write(&gh, format!("#!/bin/sh\necho '{hosts}'\n")).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::env::set_var("PATH", format!("{}:/usr/bin:/bin", programs.display()));

    let said = desk.run("github", "logout", &[("server", "https://git.example.com")]);

    let command = "gh auth logout --hostname git.example.com --user anna";
    let said = said.unwrap();
    assert!(said.contains(command), "{said}");
}
