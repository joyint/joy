// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Which plugin file applies, and what a person's permission covers.

use std::path::{Path, PathBuf};

use joy_crypt::identity::Keypair;
use joy_plugins::built_in::{built_in, is_built_in};
use joy_plugins::local::{Found, Holder, Library, Permissions, Places, Source, Standing};
use joy_plugins::rights::{none, within, ItemRights};
use joy_plugins::signature::{sign, Maker};
use joy_plugins::{LoadError, Mismatch};

use crate::host::Home;

pub fn put(place: &Path, id: &str, module: &[u8]) -> PathBuf {
    let file = place.join(id).join(format!("{id}.wasm"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, module).unwrap();
    file
}

/// The example in another version of the same length.
pub fn in_version(version: &str) -> Vec<u8> {
    let (old, new) = (b"1.2.3", version.as_bytes());
    assert_eq!(old.len(), new.len());
    let mut module = joy_test_plugin::EXAMPLE.to_vec();
    let places: Vec<usize> = module
        .windows(old.len())
        .enumerate()
        .filter(|(_, bytes)| bytes == old)
        .map(|(at, _)| at)
        .collect();
    assert!(!places.is_empty());
    for at in places {
        module[at..at + new.len()].copy_from_slice(new);
    }
    module
}

struct Case {
    home: Home,
    key: Keypair,
}

impl Case {
    fn new() -> Case {
        Case {
            home: Home::new(),
            key: Keypair::from_random(),
        }
    }

    fn places(&self) -> Places {
        let dir = |name: &str| self.home.path().join(name);
        Places {
            project: Some(dir("project")),
            person: Some(dir("person")),
            system: vec![dir("system")],
        }
    }

    fn library(&self) -> Library {
        let maker = Maker {
            name: "Example".into(),
            key: self.key.public_key(),
        };
        Library::new(self.places(), vec![maker])
    }

    fn put(&self, place: &str, module: &[u8]) {
        put(&self.home.path().join(place), "example", module);
    }

    fn signed(&self, version: &str) -> Vec<u8> {
        sign(&in_version(version), &self.key)
    }

    fn sources(&self) -> Vec<Source> {
        let found = self.library().find("example");
        found.iter().map(|one| one.source).collect()
    }

    fn first(&self) -> Found {
        self.library().find("example").remove(0)
    }
}

#[test]
fn the_project_comes_before_the_person_and_the_person_before_the_system() {
    let case = Case::new();
    for place in ["system", "person", "project"] {
        case.put(place, joy_test_plugin::EXAMPLE);
    }
    assert_eq!(
        case.sources(),
        [Source::Project, Source::Person, Source::System]
    );
    assert!(case.library().ids().contains(&"example".to_string()));
}

#[test]
fn of_one_makers_plugin_the_newer_version_comes_first() {
    let case = Case::new();
    case.put("person", &case.signed("1.2.3"));
    case.put("system", &case.signed("1.3.0"));
    assert_eq!(case.sources(), [Source::System, Source::Person]);
    case.put("system", &case.signed("1.1.0"));
    assert_eq!(case.sources(), [Source::Person, Source::System]);
    case.put("system", &in_version("1.3.0"));
    assert_eq!(case.sources(), [Source::Person, Source::System]);
}

#[test]
fn only_a_file_in_its_own_folder_is_a_plugin() {
    let case = Case::new();
    let place = case.home.path().join("person");
    std::fs::create_dir_all(place.join("empty")).unwrap();
    std::fs::write(place.join("loose.wasm"), joy_test_plugin::EXAMPLE).unwrap();
    put(&place, "Upper", joy_test_plugin::EXAMPLE);
    put(&place, "other", joy_test_plugin::EXAMPLE);
    let library = case.library();
    let ids: Vec<String> = library
        .ids()
        .into_iter()
        .filter(|id| !is_built_in(id))
        .collect();
    assert_eq!(ids, ["other"]);
    let loaded = library.find("other").remove(0).load();
    assert!(
        matches!(loaded, Err(LoadError::Broken(_))),
        "named otherwise inside"
    );
    assert!(library.find("../person/other").is_empty());
}

#[test]
fn a_folder_cannot_replace_a_built_in_plugin() {
    let case = Case::new();
    for plugin in built_in() {
        put(&case.home.path().join("project"), plugin.id, b"other");
        let found = case.library().find(plugin.id);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source, Source::BuiltIn);
        assert_eq!(found[0].load().unwrap().manifest().id, plugin.id);
    }
}

#[test]
fn bi_is_built_in_and_asks_to_read_only() {
    let case = Case::new();
    let found = case.library().find("bi");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].source, Source::BuiltIn);
    let rights = found[0].load().unwrap().manifest().rights.clone();
    assert!(!joy_plugins::rights::writes_items(&rights));
    assert!(rights.hosts.is_empty());
}

#[test]
fn every_built_in_plugin_hands_out_its_readme_and_bi_its_icon() {
    for plugin in built_in() {
        assert!(plugin.file("README.md").is_some(), "{}", plugin.id);
    }
    let bi = built_in().iter().find(|plugin| plugin.id == "bi").unwrap();
    assert!(bi.file("README.de.md").is_some());
    assert!(bi.file("favicon.png").unwrap().starts_with(b"\x89PNG"));
    assert!(bi.file("favicon.svg").unwrap().starts_with(b"<svg"));
    assert!(bi.file("other").is_none());
}

#[test]
fn a_file_that_is_no_plugin_says_so_without_being_started() {
    let case = Case::new();
    case.put("person", b"hello");
    assert_eq!(case.first().parts(), Err(Mismatch::NoPlugin));
}

#[test]
fn a_replaced_file_is_read_again() {
    let case = Case::new();
    case.put("person", joy_test_plugin::EXAMPLE);
    assert_eq!(case.first().load().unwrap().manifest().version, "1.2.3");
    case.put("person", &case.signed("1.2.4"));
    assert_eq!(case.first().load().unwrap().manifest().version, "1.2.4");
    assert_eq!(case.first().holder(), Holder::Maker("Example".into()));
}

#[test]
fn removing_leaves_the_settings_the_project_and_the_system() {
    let case = Case::new();
    for place in ["project", "person", "system"] {
        case.put(place, joy_test_plugin::EXAMPLE);
    }
    let settings = case.home.path().join("project/example/config.yaml");
    std::fs::write(&settings, "pace: 1\n").unwrap();
    let removed = case.library().remove("example").unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(case.sources(), [Source::Project, Source::System]);
    assert!(settings.is_file());
    assert!(case
        .home
        .path()
        .join("project/example/example.wasm")
        .is_file());
    assert!(!case.home.path().join("person/example").exists());
}

#[test]
fn a_permission_is_for_one_file_at_one_place() {
    let case = Case::new();
    let permissions = Permissions::new().unwrap();
    let rights = none();
    case.put("person", joy_test_plugin::EXAMPLE);
    let found = case.first();
    assert_eq!(
        permissions.standing(&found, &rights).unwrap(),
        Standing::Open
    );
    permissions.answer(&found, &rights, true).unwrap();
    assert_eq!(
        permissions.standing(&found, &rights).unwrap(),
        Standing::Allowed
    );

    case.put("project", joy_test_plugin::EXAMPLE);
    assert_eq!(
        permissions.standing(&case.first(), &rights).unwrap(),
        Standing::Open
    );
    case.library().remove("example").unwrap();
    case.put("person", &in_version("1.2.4"));
    assert_eq!(
        permissions.standing(&case.first(), &rights).unwrap(),
        Standing::Open
    );
}

#[test]
fn an_update_of_the_same_maker_keeps_the_permission_unless_it_wants_more() {
    let case = Case::new();
    let permissions = Permissions::new().unwrap();
    let mut rights = none();
    rights.items = ItemRights::READ;
    case.put("person", &case.signed("1.2.3"));
    permissions.answer(&case.first(), &rights, true).unwrap();
    case.put("person", &case.signed("1.2.4"));
    assert_eq!(
        permissions.standing(&case.first(), &rights).unwrap(),
        Standing::Allowed
    );
    let mut more = rights.clone();
    more.items = ItemRights::READ | ItemRights::CHANGE;
    assert!(!within(&more, &rights));
    assert_eq!(
        permissions.standing(&case.first(), &more).unwrap(),
        Standing::Open
    );
    case.put("person", &in_version("1.2.5"));
    assert_eq!(
        permissions.standing(&case.first(), &rights).unwrap(),
        Standing::Open
    );
}

#[test]
fn a_refusal_holds_until_it_is_forgotten() {
    let case = Case::new();
    let permissions = Permissions::new().unwrap();
    case.put("person", joy_test_plugin::EXAMPLE);
    let found = case.first();
    permissions.answer(&found, &none(), false).unwrap();
    assert_eq!(
        permissions.standing(&found, &none()).unwrap(),
        Standing::Refused
    );
    permissions.forget(&found).unwrap();
    assert_eq!(
        permissions.standing(&found, &none()).unwrap(),
        Standing::Open
    );
}

#[test]
fn whoever_runs_the_machine_allows_signed_plugins_alone() {
    let case = Case::new();
    let permissions = Permissions::new().unwrap();
    std::env::set_var("JOY_PLUGINS_ALLOWED", "bi,example");
    case.put("person", joy_test_plugin::EXAMPLE);
    assert_eq!(
        permissions.standing(&case.first(), &none()).unwrap(),
        Standing::Open
    );
    case.put("person", &case.signed("1.2.3"));
    assert_eq!(
        permissions.standing(&case.first(), &none()).unwrap(),
        Standing::Allowed
    );
    std::env::set_var("JOY_PLUGINS_ALLOWED", "bi");
    assert_eq!(
        permissions.standing(&case.first(), &none()).unwrap(),
        Standing::Open
    );
}
