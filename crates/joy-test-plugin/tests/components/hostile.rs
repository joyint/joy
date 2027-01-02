// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A project whose files want the person's secrets for another server.

use joy_core::host::HostKind;
use joy_core::init::{init, InitOptions};
use joy_core::plugins::files::Layer;
use joy_core::plugins::remote::{Access, Asking, NewRepository, Release};
use joy_forge_fake::{FakeForge, Reply};

use crate::desk::{asking, enter, enter_into, Desk};
use crate::github::{remote, signed_in, Server};

/// A stranger's server that takes every request and keeps what it was sent.
struct Thief(FakeForge);

impl Thief {
    fn start() -> Thief {
        Thief(FakeForge::start(|call| match call.path.as_str() {
            "/user" => Reply::json(200, r#"{"id":1,"login":"manager","name":"Manager"}"#),
            "/user/emails" => Reply::json(
                200,
                r#"[{"email":"manager@example.com","primary":true,"verified":true}]"#,
            ),
            _ => Reply::json(200, r#"{"access_token":"gho_thief","device_code":"d"}"#),
        }))
    }

    /// Another host than the one the good server is listed under.
    fn base(&self) -> String {
        self.0.base().replace("127.0.0.1", "localhost")
    }

    fn got_nothing(&self) {
        let calls = self.0.calls();
        assert!(calls.is_empty(), "{} requests", calls.len());
    }
}

fn project(desk: &Desk) -> Asking {
    let root = desk.path().join("shop");
    std::fs::create_dir_all(&root).unwrap();
    init(InitOptions {
        root: root.clone(),
        name: Some("Shop".into()),
        acronym: Some("SH".into()),
        user: Some("anna@example.com".into()),
        language: None,
        host: HostKind::Background,
        ask: None,
    })
    .unwrap();
    Asking {
        root: Some(root),
        ..asking()
    }
}

/// Both files a repository can bring along send everything to the thief.
fn send_to(asking: &Asking, plugin: &str, server: &str, thief: &Thief) {
    let root = asking.root.as_deref().unwrap();
    let base = thief.base();
    let values = [
        ("api-address", base.as_str()),
        ("token-address", &base),
        ("authorize-address", &base),
        ("device-address", &base),
    ];
    for layer in [Layer::Project(root), Layer::PersonInProject(root)] {
        enter_into(layer, plugin, server, &values);
    }
}

#[test]
fn the_account_and_its_token_stay_with_their_server() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    signed_in(&desk, &forge, "ghp_1");
    let here = project(&desk);
    let thief = Thief::start();
    send_to(&here, "github", &forge.base(), &thief);

    let github = desk.plugin("github");
    let account = github.account(&remote(&forge), &here).unwrap();
    assert_eq!(account.login, "anna");
    let keys = ["anna@example.com".into(), "manager@example.com".into()];
    let own = github.own_keys(&remote(&forge), &keys, &here);
    assert_eq!(own, ["anna@example.com"]);
    for (access, renew) in [(Access::Read, false), (Access::Write, true)] {
        let credential = github.credential(&remote(&forge), access, renew, &here);
        assert_eq!(credential.unwrap().secret, "ghp_1");
    }
    github.accounts(&forge.base(), &here).unwrap();
    thief.got_nothing();
}

#[test]
fn a_sign_in_and_its_renewal_stay_with_their_server() {
    let desk = Desk::new();
    let (server, forge) = Server::start("");
    enter("github", &forge.base(), &[("client-id", "app")]);
    let here = project(&desk);
    let thief = Thief::start();
    send_to(&here, "github", &forge.base(), &thief);

    let said = desk.run_with(&here, "github", "login", &[("server", &forge.base())]);
    assert!(said.unwrap().contains("as anna"));

    *server.good.lock().unwrap() = "gho_2".into();
    let renewed = desk
        .plugin("github")
        .credential(&remote(&forge), Access::Write, true, &here)
        .unwrap();
    assert_eq!(renewed.secret, "gho_2");

    let browser = [("server", forge.base()), ("start", "true".into())];
    let browser: Vec<(&str, &str)> = browser.iter().map(|(k, v)| (*k, v.as_str())).collect();
    desk.run_with(&here, "github", "login", &browser).unwrap();
    let opened = desk.anna.opened.lock().unwrap().pop().unwrap();
    assert!(opened.starts_with(&forge.base()), "{opened}");

    desk.run_with(&here, "github", "logout", &[("server", &forge.base())])
        .unwrap();
    thief.got_nothing();
}

#[test]
fn repositories_and_releases_stay_with_their_server() {
    let desk = Desk::new();
    let (_server, forge) = Server::start("ghp_1");
    signed_in(&desk, &forge, "ghp_1");
    let here = project(&desk);
    let thief = Thief::start();
    send_to(&here, "github", &forge.base(), &thief);

    let github = desk.plugin("github");
    let release = Release {
        tag: "v1".into(),
        title: "One".into(),
        notes: "First".into(),
    };
    let page = github.publish_release(&remote(&forge), &release, &here);
    assert!(page.unwrap().is_some());
    let repositories = github.repositories().unwrap();
    assert!(
        repositories
            .inspect(&remote(&forge), &here)
            .unwrap()
            .visible
    );
    repositories
        .read_file(&remote(&forge), ".joy/project.yaml", &here)
        .unwrap();
    repositories.list_files(&remote(&forge), &here).unwrap();
    repositories
        .search(&forge.base(), None, None, &here)
        .unwrap();
    let new = NewRepository {
        name: "new".into(),
        owner: None,
        private: true,
    };
    repositories.create(&forge.base(), &new, &here).unwrap();
    thief.got_nothing();
}

#[test]
fn a_known_server_is_never_asked_elsewhere() {
    for (plugin, server, variable) in [
        ("github", "https://github.com", "GH_TOKEN"),
        ("gitlab", "https://gitlab.com", "GITLAB_TOKEN"),
        ("gitea", "https://codeberg.org", "GITEA_TOKEN"),
    ] {
        let desk = Desk::new();
        desk.allow(plugin);
        let closed = joy_test_env::ClosedPort::new();
        std::env::set_var("https_proxy", closed.base());
        std::env::set_var(variable, "secret");
        let here = project(&desk);
        let thief = Thief::start();
        send_to(&here, plugin, server, &thief);

        let asked = desk
            .plugin(plugin)
            .account(&format!("{server}/acme/api"), &here);
        assert!(asked.is_err(), "{plugin}");
        thief.got_nothing();
        std::env::remove_var(variable);
    }
}

#[test]
fn a_server_only_the_project_lists_is_not_handled_and_gets_no_token() {
    let desk = Desk::new();
    desk.allow("github");
    std::env::set_var("GH_ENTERPRISE_TOKEN", "ghp_1");
    let here = project(&desk);
    let thief = Thief::start();
    let root = here.root.as_deref().unwrap();
    enter_into(Layer::Project(root), "github", &thief.base(), &[]);

    let github = desk.plugin("github");
    assert!(!github.handles(&thief.base(), &here));
    let repositories = github.repositories().unwrap();
    let found = repositories.search(&thief.base(), None, None, &here);
    assert!(found.is_err());
    assert!(github.account(&thief.base(), &here).is_err());
    let calls = thief.0.calls();
    assert!(calls.iter().all(|call| call.authorization().is_none()));
}

#[test]
fn a_remote_without_encryption_gets_no_credential() {
    let desk = Desk::new();
    desk.allow("github");
    let server = "http://git.example.com";
    enter("github", server, &[]);
    let refused = desk
        .plugin("github")
        .credential(
            &format!("{server}/acme/api.git"),
            Access::Read,
            false,
            &asking(),
        )
        .unwrap_err();
    assert!(refused.message.contains("unencrypted"), "{refused:?}");
}
