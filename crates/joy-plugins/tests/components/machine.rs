// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Plugins on a person's own machine: who is asked, and for whom a plugin
//! writes.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use joy_core::auth::issue::Operator;
use joy_core::auth::{plugin as member, IdentityKeypair};
use joy_core::host::HostKind;
use joy_core::init::{init, InitOptions};
use joy_core::model::item::Capability;
use joy_core::model::project::{Member, MemberCapabilities};
use joy_core::plugins::remote::Asking;
use joy_core::plugins::Error;
use joy_core::store::{load_project, save_project};
use joy_plugins::local::{Found, Library, Machine, Person, Places, Source, Standing, Unlocked};
use joy_plugins::services::{Nobody, Ui};
use joy_plugins::{Hosting, Manifest, Network, Policy, Scope};

use crate::host::{run, Home};
use crate::library::put;

const MANAGER: &str = "anna@example.com";
const DEVELOPER: &str = "ben@example.com";

fn seed(key: &str) -> [u8; 32] {
    let mut seed = [7; 32];
    seed[..key.len()].copy_from_slice(key.as_bytes());
    seed
}

fn unlocked(key: &str) -> Unlocked {
    Unlocked {
        member_key: key.into(),
        keypair: IdentityKeypair::from_seed(&seed(key)),
        seed: seed(key),
    }
}

/// Answers the questions in turn and counts them.
#[derive(Default)]
struct AtDesk {
    answers: Mutex<Vec<bool>>,
    asked: AtomicUsize,
    unlocked: AtomicUsize,
}

impl Person for AtDesk {
    fn ui(&self) -> Arc<dyn Ui> {
        Arc::new(Nobody)
    }

    fn allows(&self, _: &Found, _: &Manifest) -> Option<bool> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        let mut answers = self.answers.lock().unwrap();
        (!answers.is_empty()).then(|| answers.remove(0))
    }

    fn unlock(&self, _: &Path, _: HostKind) -> Result<Unlocked, Error> {
        self.unlocked.fetch_add(1, Ordering::Relaxed);
        Ok(unlocked(&std::env::var("JOY_USER").unwrap()))
    }
}

struct Case {
    home: Home,
    person: Arc<AtDesk>,
    machine: Machine,
}

impl Case {
    fn new(answers: &[bool]) -> Case {
        let home = Home::new();
        let places = Places {
            project: Some(home.path().join("here")),
            person: Some(home.path().join("person")),
            system: Vec::new(),
        };
        put(
            &home.path().join("person"),
            "example",
            joy_test_plugin::EXAMPLE,
        );
        let person = Arc::new(AtDesk {
            answers: Mutex::new(answers.to_vec()),
            ..AtDesk::default()
        });
        let machine = Machine::new(
            Library::new(places, Vec::new()),
            person.clone(),
            Arc::new(Network::new(Policy::default())),
        )
        .unwrap();
        Case {
            home,
            person,
            machine,
        }
    }

    fn project(&self) -> Asking {
        let root = self.home.path().join("shop");
        std::fs::create_dir_all(&root).unwrap();
        init(InitOptions {
            root: root.clone(),
            name: Some("Shop".into()),
            acronym: Some("SH".into()),
            user: Some(MANAGER.into()),
            language: None,
            host: HostKind::Background,
            ask: None,
        })
        .unwrap();
        let mut project = load_project(&root).unwrap();
        let may = [Capability::Implement, Capability::Create]
            .map(|capability| (capability, Default::default()));
        project
            .register_member(
                DEVELOPER,
                Member::person(MemberCapabilities::Specific(may.into_iter().collect())),
            )
            .unwrap();
        for key in [MANAGER, DEVELOPER] {
            project.member_by_key_mut(key).unwrap().verify_key =
                Some(unlocked(key).keypair.public_key().to_hex());
        }
        save_project(&root, &project).unwrap();
        Asking::in_project(root).with_host(HostKind::Interactive)
    }

    fn call(&self, asking: &Asking) -> Result<Scope, Error> {
        let chosen = self.machine.allowed_one("example", asking.host)?;
        self.machine.call(&chosen, asking, true)
    }

    fn asked(&self) -> usize {
        self.person.asked.load(Ordering::Relaxed)
    }
}

fn add_plugin(root: &Path) {
    let anna = unlocked(MANAGER);
    let operator = Operator {
        member_key: MANAGER,
        keypair: &anna.keypair,
        seed: &anna.seed,
    };
    member::add(root, operator, "example").unwrap();
}

#[test]
fn a_person_is_asked_once() {
    let case = Case::new(&[true]);
    for _ in 0..2 {
        let chosen = case.machine.allowed_one("example", HostKind::Interactive);
        assert_eq!(chosen.unwrap().found.source, Source::Person);
    }
    assert_eq!(case.asked(), 1);
    assert!(case
        .machine
        .allowed_one("example", HostKind::Background)
        .is_ok());
}

#[test]
fn a_question_nobody_answered_stores_nothing() {
    let case = Case::new(&[]);
    let open = case.machine.allowed_one("example", HostKind::Interactive);
    assert!(matches!(open, Err(Error::NotAllowed(_))));
    let found = case.machine.first("example").unwrap();
    let rights = &found.plugin.manifest().rights;
    assert_eq!(
        case.machine.permissions().standing(&found.found, rights),
        Ok(Standing::Open)
    );
}

#[test]
fn a_name_without_a_plugin_loads_none() {
    let case = Case::new(&[]);
    let translated = joy_core::store::cache_base_dir()
        .unwrap()
        .join("joy/plugins");
    assert!(matches!(
        case.machine.first("ideas"),
        Err(Error::NotFound(_))
    ));
    assert!(!translated.exists());
    case.machine.first("example").unwrap();
    assert!(translated.exists());
}

#[test]
fn nobody_is_asked_where_nobody_is_there() {
    let case = Case::new(&[]);
    for host in [HostKind::Background, HostKind::Delegated] {
        let refused = case.machine.allowed_one("example", host);
        assert!(matches!(refused, Err(Error::NotAllowed(_))), "{host}");
    }
    std::env::set_var("JOY_SESSION", "over");
    let refused = case.machine.allowed_one("example", HostKind::Interactive);
    assert!(matches!(refused, Err(Error::NotAllowed(_))));
    assert_eq!(case.asked(), 0);
}

#[test]
fn a_refused_plugin_leaves_its_place_to_the_next() {
    let case = Case::new(&[false, true]);
    put(
        &case.home.path().join("here"),
        "example",
        joy_test_plugin::EXAMPLE,
    );
    let before = case.machine.first("example").unwrap();
    assert_eq!(before.found.source, Source::Project);
    let chosen = case.machine.allowed_one("example", HostKind::Interactive);
    assert_eq!(chosen.unwrap().found.source, Source::Person);
    let after = case.machine.first("example").unwrap();
    assert_eq!(after.found.source, Source::Person);
}

#[test]
fn a_question_about_a_remote_asks_first() {
    let case = Case::new(&[false]);
    let asking = Asking::rootless().with_host(HostKind::Interactive);
    let plugins = case.machine.plugins();
    let plugin = plugins
        .iter()
        .find(|plugin| plugin.manifest().id == "example")
        .unwrap();
    assert!(case.machine.allowed(plugin, &asking).is_none());
    assert_eq!(case.asked(), 0);
    assert!(matches!(
        case.machine.scope(plugin, &asking),
        Err(Error::NotAllowed(_))
    ));
    assert_eq!(case.asked(), 1);
    let example = |plugins: Vec<Arc<joy_plugins::Plugin>>| {
        let mut ids = plugins.iter().map(|plugin| &plugin.manifest().id);
        ids.any(|id| id == "example")
    };
    assert!(!example(case.machine.plugins()));
    assert!(example(case.machine.refused()));
}

#[test]
fn a_plugin_that_is_no_member_only_reads() {
    let case = Case::new(&[true]);
    let asking = case.project();
    std::env::set_var("JOY_USER", DEVELOPER);
    let scope = case.call(&asking).unwrap();
    let plugin = case.machine.first("example").unwrap().plugin;
    assert!(run(&plugin, &scope, "create", &[("title", "A")]).is_err());
    assert!(joy_core::items::load_items(asking.root.as_ref().unwrap())
        .unwrap()
        .is_empty());
    assert_eq!(case.person.unlocked.load(Ordering::Relaxed), 0);
}

#[test]
fn a_person_proves_themself_once_and_the_plugin_writes_for_them() {
    let case = Case::new(&[true]);
    let asking = case.project();
    let root = asking.root.clone().unwrap();
    add_plugin(&root);
    std::env::set_var("JOY_USER", DEVELOPER);
    for title in ["A", "B"] {
        let scope = case.call(&asking).unwrap();
        assert_eq!(scope.caller.member.as_deref(), Some(DEVELOPER));
        let plugin = case.machine.first("example").unwrap().plugin;
        assert_eq!(
            run(&plugin, &scope, "create", &[("title", title)]).unwrap(),
            title
        );
    }
    assert_eq!(case.person.unlocked.load(Ordering::Relaxed), 1);
    let item = &joy_core::items::load_items(&root).unwrap()[0];
    let by = item.created_by.as_ref().unwrap();
    assert_eq!(by.id(), format!("example delegated-by:{DEVELOPER}"));

    std::env::set_var("JOY_USER", MANAGER);
    case.call(&asking).unwrap();
    assert_eq!(case.person.unlocked.load(Ordering::Relaxed), 2);

    std::env::set_var("JOY_USER", DEVELOPER);
    case.machine.forget_delegation("example", &root).unwrap();
    case.call(&asking).unwrap();
    assert_eq!(case.person.unlocked.load(Ordering::Relaxed), 3);
}

#[test]
fn an_ai_does_not_delegate_for_its_person() {
    let case = Case::new(&[true]);
    let asking = case.project();
    add_plugin(asking.root.as_deref().unwrap());
    std::env::set_var("JOY_USER", DEVELOPER);
    case.machine
        .allowed_one("example", HostKind::Interactive)
        .unwrap();
    let refused = case.call(&asking.with_host(HostKind::Delegated));
    assert!(matches!(refused, Err(Error::NotAllowed(_))));
    assert_eq!(case.person.unlocked.load(Ordering::Relaxed), 0);
}
