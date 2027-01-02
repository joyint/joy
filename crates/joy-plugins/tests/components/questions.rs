// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! joy's questions about remotes and repositories, answered by a plugin.

use std::sync::Arc;

use joy_core::plugins::remote::{
    self, Access, Asking, NewRepository, Release, RemotePlugin, RemotePlugins,
};
use joy_core::plugins::Error;
use joy_plugins::{Remotes, Scope};

use crate::host::{example, scope, Example, Home, Server};

const REPOSITORY: &str = "https://git.example.com/acme/api.git";

fn remote_plugin(change: impl FnOnce(&mut Option<Scope>)) -> Arc<dyn RemotePlugin> {
    let plugin = example();
    let mut scope = Some(scope(&plugin));
    change(&mut scope);
    let hosting = Example {
        plugin: Arc::new(plugin),
        scope,
    };
    Remotes::new(Arc::new(hosting))
        .list(&Asking::rootless())
        .remove(0)
}

#[test]
fn a_known_server_is_recognised_before_anything_is_allowed() {
    let _home = Home::new();
    let plugin = remote_plugin(|scope| *scope = None);
    let asking = Asking::rootless();
    assert!(plugin.handles(REPOSITORY, &asking));
    assert!(!plugin.handles("https://other.example.com/acme/api.git", &asking));
    assert_eq!(
        plugin.servers(&asking)[0].address,
        "https://git.example.com"
    );

    let refusal = plugin
        .credential(REPOSITORY, Access::Write, false, &asking)
        .unwrap_err();
    assert_eq!(refusal.reason, "not-allowed");
    assert!(matches!(
        plugin.account(REPOSITORY, &asking),
        Err(Error::NotAllowed(_))
    ));
}

#[test]
fn a_server_of_ones_own_is_asked_who_it_is() {
    let _home = Home::new();
    let server = Server::new(|_| ("200 OK", String::new(), "example".into()));
    let plugin = remote_plugin(|_| {});
    let asking = Asking::rootless();
    let url = format!("{}/acme/api.git", server.base());
    assert!(plugin.handles(&url, &asking));
    assert!(plugin.handles(&url, &asking));
    assert_eq!(server.seen().len(), 1);
}

#[test]
fn a_remote_gets_its_credential_and_its_account() {
    let _home = Home::new();
    let plugin = remote_plugin(|_| {});
    let asking = Asking::rootless();
    let credential = plugin
        .credential(REPOSITORY, Access::Write, true, &asking)
        .unwrap();
    assert_eq!(credential.username, "anna");
    assert_eq!(credential.secret, "https://git.example.com new");
    let refusal = plugin
        .credential(REPOSITORY, Access::Release, false, &asking)
        .unwrap_err();
    assert_eq!((refusal.reason.as_str(), refusal.ttl_s), ("no-access", 60));

    let account = plugin.account(REPOSITORY, &asking).unwrap();
    assert_eq!(account.verified_addresses(), ["anna@example.com"]);
    assert_eq!(
        plugin.web_url(REPOSITORY, &asking).as_deref(),
        Some("https://git.example.com/acme/api")
    );
    let release = Release {
        tag: "v1".into(),
        ..Release::default()
    };
    assert_eq!(
        plugin.publish_release(REPOSITORY, &release, &asking),
        Ok(Some("https://git.example.com/releases/v1".into()))
    );
}

#[test]
fn only_members_that_were_asked_about_are_answered() {
    let _home = Home::new();
    let plugin = remote_plugin(|_| {});
    let asked = [
        "anna@example.com".to_string(),
        "ben@example.com".to_string(),
    ];
    assert_eq!(
        plugin.own_keys(REPOSITORY, &asked, &Asking::rootless()),
        ["anna@example.com"]
    );
}

#[test]
fn a_plugin_that_may_not_vouch_says_nothing_about_persons() {
    let _home = Home::new();
    let plugin = remote_plugin(|scope| {
        scope.as_mut().unwrap().rights.vouches_identity = false;
    });
    let asking = Asking::rootless();
    assert!(matches!(
        plugin.account(REPOSITORY, &asking),
        Err(Error::NotAllowed(_))
    ));
    let asked = ["anna@example.com".to_string()];
    assert!(plugin.own_keys(REPOSITORY, &asked, &asking).is_empty());
    let hidden = "ben@hidden.example.com";
    assert_eq!(plugin.recognise_address(hidden, &asking), None);
}

#[test]
fn repositories_are_read_without_a_clone() {
    let _home = Home::new();
    let plugin = remote_plugin(|_| {});
    let repositories = plugin.repositories().unwrap();
    let asking = Asking::rootless();
    let details = repositories.inspect(REPOSITORY, &asking).unwrap();
    assert!(details.visible && !details.writable);
    assert_eq!(
        repositories.read_file(REPOSITORY, "README.md", &asking),
        Ok(Some("hello".into()))
    );
    assert_eq!(
        repositories.read_file(REPOSITORY, "missing", &asking),
        Ok(None)
    );
    assert_eq!(
        repositories.list_files(REPOSITORY, &asking).unwrap().paths,
        ["README.md"]
    );
    assert_eq!(
        repositories
            .protected_branches(REPOSITORY, &asking)
            .unwrap(),
        ["main", "release/*"]
    );
    let page = repositories
        .search("https://git.example.com", Some("api"), None, &asking)
        .unwrap();
    assert_eq!(page.next.as_deref(), Some("2"));
    assert_eq!(page.repositories[0].title, "api");
    assert!(page.repositories[0].read_only);
}

#[test]
fn a_refused_repository_names_what_is_missing() {
    let _home = Home::new();
    let plugin = remote_plugin(|_| {});
    let refused = plugin
        .repositories()
        .unwrap()
        .create(
            "https://git.example.com",
            &NewRepository::default(),
            &Asking::rootless(),
        )
        .unwrap_err();
    assert!(matches!(refused.error, Error::Denied(_)));
    assert_eq!(
        (refused.needed, refused.have),
        (vec!["repo".into()], vec!["read".into()])
    );
    assert!(refused.url.is_some());
}

#[test]
fn the_project_finds_its_plugin() {
    let _home = Home::new();
    let plugin = example();
    remote::register(Arc::new(Remotes::new(Arc::new(Example {
        scope: Some(scope(&plugin)),
        plugin: Arc::new(plugin),
    }))));
    let remotes = [("origin".to_string(), REPOSITORY.to_string())];
    let (plugin, url) = remote::responsible(None, &remotes, &Asking::rootless()).unwrap();
    assert_eq!((plugin.id(), url.as_str()), ("example", REPOSITORY));
}
