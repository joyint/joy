// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Installing from a registry on this machine.

use std::sync::Arc;

use joy_core::plugins::Error;
use joy_plugins::local::{Library, Places};
use joy_plugins::registry::{Index, Offer, Registry};
use joy_plugins::{Mismatch, Network, Policy};

use crate::host::{Home, Server};

/// A registry with `offer`, which hands out the text `file` as every file.
fn registry(offer: Offer, file: &'static str) -> (Server, Registry) {
    let index = serde_json::to_string(&Index {
        plugins: vec![offer],
    })
    .unwrap();
    let server = Server::new(move |path| match path {
        "/index.json" => ("200 OK", String::new(), index.clone()),
        "/example/1.2.3/example.wasm" => ("200 OK", String::new(), file.to_string()),
        _ => ("404 Not Found", String::new(), String::new()),
    });
    let network = Arc::new(Network::new(Policy::default()));
    let registry = Registry::new(&format!("{}/", server.base()), network);
    (server, registry)
}

fn sha256(text: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(text))
}

#[test]
fn an_offer_says_what_the_module_is() {
    let _home = Home::new();
    let offer = Offer::of(joy_test_plugin::EXAMPLE).unwrap();
    assert_eq!(
        (offer.id.as_str(), offer.version.as_str()),
        ("example", "1.2.3")
    );
    assert_eq!(offer.url, "example/1.2.3/example.wasm");
    assert_eq!(offer.summary, "Tries out what a plugin may do.");
    assert!(offer
        .offers
        .contains(&"joy:plugin/plugin@1.0.0".to_string()));
    offer.fits().unwrap();
}

#[test]
fn a_file_has_to_be_the_one_the_index_names() {
    let _home = Home::new();
    let mut offer = Offer::of(joy_test_plugin::EXAMPLE).unwrap();
    offer.sha256 = sha256("the file");
    let (_server, ours) = registry(offer.clone(), "the file");
    let listed = ours.index().unwrap().plugins.remove(0);
    assert_eq!(listed, offer);
    assert_eq!(ours.module(&listed).unwrap(), b"the file");

    let (_server, changed) = registry(offer.clone(), "another file");
    assert!(matches!(changed.module(&offer), Err(Error::Failed(_))));
    offer.url = "example/9.9.9/example.wasm".into();
    assert!(matches!(changed.module(&offer), Err(Error::Failed(_))));
}

#[test]
fn a_plugin_for_a_newer_joy_is_not_fetched() {
    let _home = Home::new();
    let mut offer = Offer::of(joy_test_plugin::EXAMPLE).unwrap();
    offer.needs.push("joy:calendar/calendar@1.0.0".into());
    assert_eq!(offer.fits(), Err(Mismatch::JoyTooOld));
    let (server, registry) = registry(offer.clone(), "the file");
    assert!(matches!(
        registry.module(&offer),
        Err(Error::Unavailable(_))
    ));
    assert!(server.seen().is_empty());
}

#[test]
fn an_installed_plugin_lies_in_the_persons_directory() {
    let home = Home::new();
    let place = home.path().join("person");
    let library = Library::new(
        Places {
            person: Some(place.clone()),
            ..Places::default()
        },
        Vec::new(),
    );
    let offer = Offer::of(joy_test_plugin::EXAMPLE).unwrap();
    let file = library.put(&offer, joy_test_plugin::EXAMPLE).unwrap();
    assert_eq!(file, place.join("example/example.wasm"));
    assert_eq!(library.find("example").len(), 1);

    let mut other = offer.clone();
    other.version = "2.0.0".into();
    assert!(library.put(&other, joy_test_plugin::EXAMPLE).is_err());
    other = offer;
    other.id = "other".into();
    assert!(library.put(&other, joy_test_plugin::EXAMPLE).is_err());
    assert!(library.find("other").is_empty());
}

#[test]
fn a_registry_is_read_over_https_except_on_this_machine() {
    let _home = Home::new();
    let network = Arc::new(Network::new(Policy::default()));
    let refused = Registry::new("http://plugins.example.com", network).index();
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("not encrypted"), "{refused}");
}
