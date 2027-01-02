// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A plugin as a project member: who adds and removes it, who delegates to it
//! and for how long, and what the guard lets it do.

use std::path::Path;

use joy_core::auth::issue::{plugin_token, Operator};
use joy_core::auth::{plugin, redeem, session, IdentityKeypair};
use joy_core::guard::{Action, Guard, Verdict};
use joy_core::identity::Identity;
use joy_core::init::{init, InitOptions};
use joy_core::model::item::{Capability, Status};
use joy_core::model::project::{Member, MemberCapabilities, MemberKind};
use joy_core::store::{load_project, save_project};

pub const MANAGER: &str = "anna@example.com";
pub const DEVELOPER: &str = "ben@example.com";
pub const READER: &str = "cleo@example.com";
pub const PLUGIN: &str = "msplanner";

pub struct Person {
    pub key: &'static str,
    seed: [u8; 32],
    keypair: IdentityKeypair,
}

impl Person {
    pub fn new(key: &'static str) -> Self {
        let mut seed = [7u8; 32];
        seed[..key.len()].copy_from_slice(key.as_bytes());
        Self {
            key,
            seed,
            keypair: IdentityKeypair::from_seed(&seed),
        }
    }

    pub fn operator(&self) -> Operator<'_> {
        Operator {
            member_key: self.key,
            keypair: &self.keypair,
            seed: &self.seed,
        }
    }

    pub fn identity(&self) -> Identity {
        Identity::new(self.key, None, true)
    }
}

pub fn caps(list: &[Capability]) -> MemberCapabilities {
    MemberCapabilities::Specific(list.iter().map(|c| (*c, Default::default())).collect())
}

/// A project of three people: one who manages, one who works on items, one who
/// may do nothing to them.
pub fn a_project(root: &Path) {
    init(InitOptions {
        root: root.to_path_buf(),
        name: Some("Shop".into()),
        acronym: Some("SH".into()),
        user: Some(MANAGER.into()),
        language: None,
        host: joy_core::host::HostKind::Background,
        ask: None,
    })
    .unwrap();
    let mut project = load_project(root).unwrap();
    for (key, may) in [
        (
            DEVELOPER,
            caps(&[
                Capability::Implement,
                Capability::Create,
                Capability::Assign,
            ]),
        ),
        (READER, caps(&[Capability::Implement])),
    ] {
        project.register_member(key, Member::person(may)).unwrap();
    }
    for key in [MANAGER, DEVELOPER, READER] {
        project.member_by_key_mut(key).unwrap().verify_key =
            Some(Person::new(key).keypair.public_key().to_hex());
    }
    save_project(root, &project).unwrap();
}

/// The plugin acting for `person`, who delegates to it now.
pub fn acting_for(root: &Path, person: &Person) -> Identity {
    let token = plugin_token(root, person.operator(), PLUGIN).unwrap();
    plugin::identity(&load_project(root).unwrap(), PLUGIN, &token).unwrap()
}

fn said_format(root: &Path) -> String {
    std::fs::read_to_string(root.join(".joy/project.yaml"))
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string()
}

#[test]
fn only_a_manager_adds_and_removes_a_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    a_project(root);
    let (anna, ben) = (Person::new(MANAGER), Person::new(DEVELOPER));

    let err = plugin::add(root, ben.operator(), PLUGIN)
        .unwrap_err()
        .to_string();
    assert!(err.contains("'manage'"), "{err}");
    assert_ne!(said_format(root), "format: 7");

    assert!(plugin::add(root, anna.operator(), PLUGIN).unwrap());
    assert!(!plugin::add(root, anna.operator(), PLUGIN).unwrap());
    let project = load_project(root).unwrap();
    assert_eq!(project.kind_of(PLUGIN), MemberKind::Plugin);
    assert_eq!(plugin::plugins(&project), vec![PLUGIN.to_string()]);
    plugin::active(&project, PLUGIN).unwrap();
    assert_eq!(said_format(root), "format: 7");

    assert!(plugin::remove(root, &ben.identity(), PLUGIN).is_err());
    assert!(plugin::remove(root, &anna.identity(), PLUGIN).unwrap());
    assert!(!plugin::remove(root, &anna.identity(), PLUGIN).unwrap());
    assert!(!load_project(root).unwrap().has_member_key(PLUGIN));
}

#[test]
fn the_format_of_a_plugin_member_goes_with_the_last_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    a_project(root);
    let anna = Person::new(MANAGER);
    plugin::add(root, anna.operator(), PLUGIN).unwrap();
    assert_eq!(said_format(root), "format: 7");
    assert!(plugin::remove(root, &anna.identity(), PLUGIN).unwrap());
    assert_eq!(said_format(root), "format: 6");
}

#[test]
fn a_plugin_changed_by_hand_is_not_active() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    a_project(root);
    plugin::add(root, Person::new(MANAGER).operator(), PLUGIN).unwrap();
    let identity = acting_for(root, &Person::new(DEVELOPER));

    let mut project = load_project(root).unwrap();
    project
        .member_by_key_mut(PLUGIN)
        .unwrap()
        .set_capabilities(caps(&[Capability::Create, Capability::Delete]));
    save_project(root, &project).unwrap();
    let err = plugin::active(&project, PLUGIN).unwrap_err();
    assert!(err.contains("changed without a signature"), "{err}");
    let verdict = Guard::load(root)
        .unwrap()
        .check(&Action::DeleteItem, &identity);
    assert!(verdict.is_denied(), "{verdict:?}");
}

#[test]
fn everybody_delegates_for_themself_and_without_an_end() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    a_project(root);
    let ben = Person::new(DEVELOPER);
    let err = plugin_token(root, ben.operator(), PLUGIN)
        .unwrap_err()
        .to_string();
    assert!(err.contains("has to add it first"), "{err}");

    plugin::add(root, Person::new(MANAGER).operator(), PLUGIN).unwrap();
    let token = plugin_token(root, ben.operator(), PLUGIN).unwrap();
    let claims = joy_core::auth::token::decode_token(&token).unwrap().claims;
    assert_eq!(claims.expires, None);

    // a second machine gets a token of the same delegation
    let before = load_project(root).unwrap();
    let second = plugin_token(root, ben.operator(), PLUGIN).unwrap();
    let project = load_project(root).unwrap();
    assert_eq!(before, project);
    for token in [&token, &second] {
        let identity = plugin::identity(&project, PLUGIN, token).unwrap();
        assert_eq!(
            identity.log_user(),
            "msplanner delegated-by:ben@example.com"
        );
        assert!(identity.authenticated);
    }

    // and it makes no session
    let refused = redeem::redeem_ai_session(&project, &session::project_id_of(&project), &token);
    assert!(refused.is_err());
}

#[test]
fn a_delegation_ends_with_the_person_and_with_the_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    a_project(root);
    let (anna, ben) = (Person::new(MANAGER), Person::new(DEVELOPER));
    plugin::add(root, anna.operator(), PLUGIN).unwrap();
    let token = plugin_token(root, ben.operator(), PLUGIN).unwrap();

    let mut without_ben = load_project(root).unwrap();
    without_ben.remove_member(DEVELOPER);
    assert!(plugin::identity(&without_ben, PLUGIN, &token).is_err());

    plugin::remove(root, &anna.identity(), PLUGIN).unwrap();
    plugin::add(root, anna.operator(), PLUGIN).unwrap();
    let project = load_project(root).unwrap();
    assert!(plugin::identity(&project, PLUGIN, &token).is_err());
    acting_for(root, &ben);
    let project = load_project(root).unwrap();
    assert!(
        plugin::identity(&project, PLUGIN, &token).is_err(),
        "a token from before stays spent after delegating again"
    );
}

#[test]
fn a_delegation_made_elsewhere_is_taken_only_from_its_person() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    a_project(root);
    plugin::add(root, Person::new(MANAGER).operator(), PLUGIN).unwrap();
    let mut project = load_project(root).unwrap();
    let token = plugin_token(root, Person::new(DEVELOPER).operator(), PLUGIN).unwrap();
    let salt = load_project(root)
        .unwrap()
        .member_by_key(DEVELOPER)
        .unwrap()
        .delegation_to(PLUGIN)
        .unwrap()
        .delegation_salt
        .clone()
        .unwrap();

    let before = project.clone();
    assert!(plugin::accept(&mut project, PLUGIN, READER, &salt, &token).is_err());
    assert_eq!(project, before);
    assert!(plugin::accept(&mut project, PLUGIN, DEVELOPER, &salt, &token).unwrap());
    assert!(!plugin::accept(&mut project, PLUGIN, DEVELOPER, &salt, &token).unwrap());
    plugin::identity(&project, PLUGIN, &token).unwrap();
}

#[test]
fn the_guard_holds_a_plugin_to_gates_and_to_its_person() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    a_project(root);
    plugin::add(root, Person::new(MANAGER).operator(), PLUGIN).unwrap();
    let for_ben = acting_for(root, &Person::new(DEVELOPER));
    let for_cleo = acting_for(root, &Person::new(READER));
    let for_anna = acting_for(root, &Person::new(MANAGER));
    let path = root.join(".joy/project.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!("{text}status_rules:\n  review -> closed:\n    allow_ai: false\n"),
    )
    .unwrap();
    let guard = Guard::load(root).unwrap();

    let close = Action::ChangeStatus {
        from: Status::Review,
        to: Status::Closed,
    };
    match guard.check(&close, &for_ben) {
        Verdict::Deny(reason) => assert!(reason.contains("allow_ai: false"), "{reason}"),
        other => panic!("{other:?}"),
    }
    let start = Action::ChangeStatus {
        from: Status::Open,
        to: Status::InProgress,
    };
    assert_eq!(guard.check(&start, &for_ben), Verdict::Allow);
    assert_eq!(guard.check(&Action::CreateItem, &for_ben), Verdict::Allow);
    assert_eq!(guard.check(&Action::AssignItem, &for_ben), Verdict::Allow);
    for action in [Action::DeleteItem, Action::CreateJob, Action::ManageProject] {
        assert!(guard.check(&action, &for_anna).is_denied(), "{action:?}");
    }

    // what the person may not do, the plugin does not do for them
    assert!(guard.check(&Action::CreateItem, &for_cleo).is_denied());
    assert!(guard.check(&Action::ManageMilestone, &for_ben).is_denied());
    assert_eq!(
        guard.check(&Action::ManageMilestone, &for_anna),
        Verdict::Allow
    );

    let unproven = Identity {
        authenticated: false,
        ..for_ben.clone()
    };
    assert!(guard.check(&Action::CreateItem, &unproven).is_denied());
    let for_nobody = Identity {
        delegated_by: None,
        ..for_ben
    };
    assert!(guard.check(&Action::CreateItem, &for_nobody).is_denied());
}
