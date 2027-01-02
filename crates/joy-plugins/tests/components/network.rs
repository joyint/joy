// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a plugin reaches over the network.

use std::sync::Arc;
use std::time::Duration;

use joy_core::plugins::Error;
use joy_plugins::{Network, Policy};

use crate::host::{example, run, scope, Home, Server};

fn hello() -> Server {
    Server::new(|_| ("200 OK", String::new(), "hello".into()))
}

fn moved_to(target: String) -> Server {
    Server::new(move |path| match path {
        "/start" => (
            "302 Found",
            format!("Location: {target}\r\n"),
            String::new(),
        ),
        _ => ("200 OK", String::new(), "arrived".into()),
    })
}

#[test]
fn a_server_given_with_the_command_is_reached_and_no_other() {
    let _home = Home::new();
    let (given, other) = (hello(), hello());
    let plugin = example();
    let scope = scope(&plugin);
    let server = given.base();
    let read = |url: String| {
        run(
            &plugin,
            &scope,
            "get",
            &[("url", &url), ("server", &server)],
        )
    };

    assert_eq!(read(given.base()).unwrap(), "200 hello");
    let refused = read(other.base());
    assert!(matches!(refused, Err(Error::Denied(_))), "{refused:?}");
    assert!(other.seen().is_empty());
}

#[test]
fn a_server_from_the_settings_is_reached() {
    use joy_plugins::local::ValueFor;

    let _home = Home::new();
    let server = hello();
    let plugin = example();
    let scope = scope(&plugin);
    joy_plugins::local::change_setting(
        &plugin,
        None,
        "server",
        None,
        ValueFor::Me,
        Some(&server.base()),
    )
    .unwrap();
    assert_eq!(
        run(&plugin, &scope, "get", &[("url", &server.base())]).unwrap(),
        "200 hello"
    );
}

#[test]
fn a_remote_is_reached_when_the_plugin_handles_it() {
    let _home = Home::new();
    let ours = Server::new(|_| ("200 OK", String::new(), "example".into()));
    let foreign = hello();
    let plugin = example();
    let mut scope = scope(&plugin);
    scope.remotes = vec![
        format!("{}/acme/api.git", ours.base()),
        format!("{}/acme/api.git", foreign.base()),
    ];
    let read = |server: &Server| {
        let url = format!("{}/x", server.base());
        run(&plugin, &scope, "get", &[("url", &url)])
    };
    assert_eq!(read(&ours).unwrap(), "200 example");
    assert!(matches!(read(&foreign), Err(Error::Denied(_))));
}

#[test]
fn a_redirect_is_followed_but_never_out_of_the_allowed_servers() {
    let _home = Home::new();
    let plugin = example();
    let scope = scope(&plugin);
    let read = |server: &Server| {
        let url = format!("{}/start", server.base());
        run(
            &plugin,
            &scope,
            "get",
            &[("url", &url), ("server", &server.base())],
        )
    };
    assert_eq!(read(&moved_to("/end".into())).unwrap(), "200 arrived");

    let outside = hello();
    let refused = read(&moved_to(format!("{}/end", outside.base())));
    assert!(matches!(refused, Err(Error::Denied(_))), "{refused:?}");
    assert!(outside.seen().is_empty());
}

#[test]
fn a_request_arrives_as_it_was_written() {
    let _home = Home::new();
    let server = hello();
    let plugin = example();
    let scope = scope(&plugin);
    let url = format!("{}/form?x=1", server.base());
    run(
        &plugin,
        &scope,
        "post",
        &[("url", &url), ("server", &server.base())],
    )
    .unwrap();
    let [request] = &server.seen()[..] else {
        panic!("one request");
    };
    assert_eq!(request.line, "POST /form?x=1 HTTP/1.1");
    assert_eq!(request.body, "name=a%20b");
    assert!(request
        .headers
        .to_lowercase()
        .contains("authorization: bearer s3cr3t"));
}

#[test]
fn nobody_there_is_not_the_same_as_not_allowed() {
    let _home = Home::new();
    let closed = joy_test_env::ClosedPort::new();
    let plugin = example();
    let scope = scope(&plugin);
    let url = format!("http://127.0.0.1:{}/", closed.port());
    let said = run(&plugin, &scope, "get", &[("url", &url), ("server", &url)]);
    assert!(matches!(said, Err(Error::Unreachable(_))), "{said:?}");
}

#[test]
fn a_host_keeps_plugins_out_of_its_own_network_except_where_it_says_so() {
    let _home = Home::new();
    let server = hello();
    let plugin = example();
    let mut scope = scope(&plugin);
    let mut read = |policy: Policy| {
        scope.network = Arc::new(Network::new(policy));
        let base = server.base();
        run(&plugin, &scope, "get", &[("url", &base), ("server", &base)])
    };
    let outside = Policy {
        outside_only: true,
        ..Policy::default()
    };
    assert!(matches!(read(outside.clone()), Err(Error::Denied(_))));
    assert!(server.seen().is_empty());

    let listed = Policy {
        inside: vec!["127.0.0.1".into()],
        ..outside
    };
    assert_eq!(read(listed).unwrap(), "200 hello");

    let others = Policy {
        servers: Some(vec!["*.example.com".into()]),
        ..Policy::default()
    };
    assert!(matches!(read(others), Err(Error::Denied(_))));
}

#[test]
fn a_proxy_carries_the_requests_except_to_the_hosts_taken_out() {
    let _home = Home::new();
    let proxy = hello();
    std::env::set_var("https_proxy", proxy.base());
    std::env::set_var("NO_PROXY", "direct.invalid, other.invalid");
    let plugin = example();
    let scope = scope(&plugin);
    let read = |server: &str| {
        run(
            &plugin,
            &scope,
            "get",
            &[("url", server), ("server", server)],
        )
    };

    let _ = read("https://git.invalid");
    let seen = proxy.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].line, "CONNECT git.invalid:443 HTTP/1.1");
    for direct in ["https://direct.invalid", "https://other.invalid"] {
        assert!(read(direct).is_err());
    }
    assert_eq!(proxy.seen().len(), 1);
}

#[test]
fn nothing_goes_unencrypted_to_another_machine() {
    let _home = Home::new();
    let proxy = hello();
    std::env::set_var("http_proxy", proxy.base());
    let plugin = example();
    let server = "http://git.invalid";
    let read = run(
        &plugin,
        &scope(&plugin),
        "get",
        &[("url", server), ("server", server)],
    );
    let refused = read.unwrap_err().to_string();
    assert!(refused.contains("nothing unencrypted"), "{refused}");
    assert!(proxy.seen().is_empty());
}

#[test]
fn a_proxy_joy_cannot_use_is_named() {
    let _home = Home::new();
    std::env::set_var("http_proxy", "socks5://127.0.0.1:1080");
    let network = Network::new(Policy::default());
    let refused = network.read("http://git.invalid/", Duration::from_secs(5));
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("SOCKS proxy"), "{refused}");
}

#[test]
fn the_git_config_of_the_project_names_its_proxy() {
    let home = Home::new();
    let proxy = hello();
    let root = home.path().join("shop");
    let repository = git2::Repository::init(&root).unwrap();
    let mut config = repository.config().unwrap();
    config.set_str("http.proxy", &proxy.base()).unwrap();
    let read = |network: Network| {
        let _ = network.read("http://git.invalid/", Duration::from_secs(5));
        proxy.seen().len()
    };
    assert_eq!(read(Network::new(Policy::default())), 0);
    let ours = Network::new(Policy::default()).of_project(Some(root));
    assert_eq!(read(ours), 1);
}
