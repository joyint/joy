// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a plugin reads of a project and writes into it, on a checkout.

use std::path::Path;

use joy_core::auth::plugin;
use joy_core::crypt::{clear_active_zone_keys, set_active_zone_keys};
use joy_core::event_log::read_all_events;
use joy_core::identity::Identity;
use joy_core::items::{find_item_file, load_item, save_item, update_item};
use joy_core::model::item::{Assignee, Capability, Item, ItemType, Priority, Status, Validity};
use joy_core::plugins::project::{Patch, ProjectAccess};
use joy_core::plugins::project_access::CheckoutAccess;
use joy_core::plugins::Error;
use joy_core::store::{load_project, save_project};

use crate::plugin_member::{
    a_project, acting_for, caps, Person, DEVELOPER, MANAGER, PLUGIN, READER,
};

const FAR_PAST: &str = "2020-01-01T00:00:00Z";
const FAR_FUTURE: &str = "2100-01-01T00:00:00Z";

fn with_plugin(root: &Path) {
    a_project(root);
    plugin::add(root, Person::new(MANAGER).operator(), PLUGIN).unwrap();
}

fn access(root: &Path, person: &'static str) -> CheckoutAccess {
    CheckoutAccess::new(root, acting_for(root, &Person::new(person)))
}

fn gate(root: &Path, step: &str) {
    let path = root.join(".joy/project.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!("{text}status_rules:\n  {step}:\n    allow_ai: false\n"),
    )
    .unwrap();
}

fn titled(title: &str) -> Patch {
    Patch {
        title: Some(title.into()),
        kind: Some("task".into()),
        ..Patch::default()
    }
}

fn logged(root: &Path) -> Vec<(String, String, String)> {
    read_all_events(root)
        .unwrap()
        .into_iter()
        .map(|event| {
            (
                event.event_type,
                event.details.unwrap_or_default(),
                event.user.id().to_string(),
            )
        })
        .collect()
}

fn stored(root: &Path, id: &str, title: &str) -> Item {
    let item = Item::new(
        id.into(),
        title.into(),
        ItemType::Task,
        Priority::Medium,
        vec![],
    );
    save_item(root, &item).unwrap();
    item
}

#[test]
fn an_item_is_created_for_the_person() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let plugin = access(root, DEVELOPER);
    let item = plugin
        .create_item(
            Patch {
                description: Some(Some("Two columns".into())),
                status: Some("in-progress".into()),
                assignees: Some(vec![DEVELOPER.into()]),
                start: Some(Some("2030-05-01".into())),
                until: Some(Some("2030-05-02T10:00:00+02:00".into())),
                ..titled(" Checkout page ")
            },
            None,
        )
        .unwrap();
    assert_eq!(item.title, "Checkout page");
    assert_eq!(item.status, "in-progress");
    assert_eq!(item.assignees, vec![DEVELOPER.to_string()]);
    assert_eq!(item.start.as_deref(), Some("2030-05-01"));
    assert_eq!(item.until.as_deref(), Some("2030-05-02T08:00:00Z"));
    assert_eq!(plugin.items().unwrap(), vec![item.clone()]);

    let by = format!("{PLUGIN} delegated-by:{DEVELOPER}");
    let kept = load_item(root, &item.id).unwrap();
    assert_eq!(kept.created_by.unwrap().id(), by);
    let log = logged(root);
    for (kind, details) in [
        ("item.created", ""),
        ("item.status_changed", "new -> in-progress"),
        ("item.assigned", DEVELOPER),
    ] {
        assert!(
            log.contains(&(kind.into(), details.into(), by.clone())),
            "{kind}: {log:?}"
        );
    }
}

#[test]
fn a_new_item_needs_title_and_kind_and_is_no_job() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let plugin = access(root, DEVELOPER);
    for patch in [
        titled("  "),
        Patch {
            kind: None,
            ..titled("A")
        },
        Patch {
            kind: Some("job".into()),
            ..titled("A")
        },
        Patch {
            parent: Some(Some("SH-0FFF-00".into())),
            ..titled("A")
        },
        Patch {
            effort: Some(Some(9)),
            ..titled("A")
        },
        Patch {
            until: Some(Some("tomorrow".into())),
            ..titled("A")
        },
    ] {
        let answer = plugin.create_item(patch, None);
        assert!(matches!(answer, Err(Error::Invalid(_))), "{answer:?}");
    }
    assert!(plugin.items().unwrap().is_empty());
}

#[test]
fn what_the_person_may_not_do_the_plugin_is_denied() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let plugin = access(root, READER);
    let answer = plugin.create_item(titled("A"), None);
    assert!(matches!(answer, Err(Error::Denied(_))), "{answer:?}");
    let answer = plugin.create_milestone("Beta");
    assert!(matches!(answer, Err(Error::Denied(_))), "{answer:?}");
    assert!(logged(root).iter().any(|(kind, _, by)| {
        kind == "guard.denied" && *by == format!("{PLUGIN} delegated-by:{READER}")
    }));

    let id = access(root, MANAGER).create_milestone("Beta").unwrap();
    let milestones = plugin.milestones().unwrap();
    assert_eq!(milestones.len(), 1);
    assert_eq!((&milestones[0].id, &*milestones[0].title), (&id, "Beta"));
}

#[test]
fn a_plugin_that_is_no_member_only_reads() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    a_project(root);
    stored(root, "SH-0001-AA", "A");
    let plugin = CheckoutAccess::reading(root);
    assert_eq!(plugin.items().unwrap().len(), 1);
    for answer in [
        plugin.create_item(titled("B"), None).map(|_| ()),
        plugin.add_comment("SH-0001-AA", "Hi", None).map(|_| ()),
        plugin.create_milestone("Beta").map(|_| ()),
        plugin
            .update_item("SH-0001-AA", titled("B"), None, None, None)
            .map(|_| ()),
    ] {
        assert!(matches!(answer, Err(Error::Denied(_))), "{answer:?}");
    }
}

#[test]
fn each_side_keeps_what_only_it_changed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let plugin = access(root, DEVELOPER);
    let mut item = stored(root, "SH-0001-AA", "Old");
    item.tags = vec!["web".into(), "shop".into()];
    item.priority = Priority::High;
    update_item(root, &item).unwrap();
    let base = Patch {
        title: Some("Old".into()),
        priority: Some("medium".into()),
        tags: Some(vec!["web".into()]),
        description: Some(None),
        ..Patch::default()
    };
    let patch = Patch {
        title: Some("New".into()),
        priority: Some("medium".into()),
        tags: Some(vec!["web".into(), "urgent".into()]),
        description: Some(Some("Text".into())),
        effort: Some(Some(3)),
        ..Patch::default()
    };
    let written = plugin
        .update_item(&item.id, patch.clone(), Some(base), Some(FAR_PAST), None)
        .unwrap();
    assert!(written.changed && written.denied.is_empty());
    assert_eq!(written.item.title, "New");
    assert_eq!(written.item.priority, "high");
    assert_eq!(written.item.description.as_deref(), Some("Text"));
    let mut tags = written.item.tags.clone();
    tags.sort();
    assert_eq!(tags, ["shop", "urgent", "web"]);
    assert_eq!(
        written.item.effort, None,
        "a field the base does not know stays"
    );

    let again = plugin
        .update_item(&item.id, patch.clone(), Some(patch), None, None)
        .unwrap();
    assert!(!again.changed);
    assert_eq!(again.item, written.item);
}

#[test]
fn the_later_change_of_one_field_wins() {
    for (at, title) in [(FAR_PAST, "Ours"), (FAR_FUTURE, "Theirs")] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        with_plugin(root);
        let item = stored(root, "SH-0001-AA", "Ours");
        let say = |title: &str| Patch {
            title: Some(title.into()),
            ..Patch::default()
        };
        let written = access(root, DEVELOPER)
            .update_item(&item.id, say("Theirs"), Some(say("Base")), Some(at), None)
            .unwrap();
        assert_eq!(written.item.title, title);
        assert_eq!(written.changed, title == "Theirs");
    }
}

#[test]
fn without_a_base_the_patch_applies_and_clears() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let mut item = stored(root, "SH-0001-AA", "A");
    item.description = Some("Text".into());
    item.effort = Some(2);
    item.assignees = vec![Assignee {
        member: DEVELOPER.into(),
        capabilities: vec![Capability::Review],
    }];
    update_item(root, &item).unwrap();
    let written = access(root, DEVELOPER)
        .update_item(
            &item.id,
            Patch {
                description: Some(None),
                effort: Some(None),
                assignees: Some(vec![DEVELOPER.into(), MANAGER.into()]),
                ..Patch::default()
            },
            None,
            Some(FAR_PAST),
            None,
        )
        .unwrap();
    assert_eq!(written.item.description, None);
    assert_eq!(written.item.effort, None);
    let kept = load_item(root, &item.id).unwrap();
    assert_eq!(kept.assignees[0], item.assignees[0]);
    assert_eq!(kept.assignees[1].member.id(), MANAGER);
}

#[test]
fn a_refused_field_does_not_hold_back_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    gate(root, "new -> closed");
    let mut project = load_project(root).unwrap();
    project
        .member_by_key_mut(DEVELOPER)
        .unwrap()
        .set_capabilities(caps(&[Capability::Create]));
    save_project(root, &project).unwrap();
    let item = stored(root, "SH-0001-AA", "A");
    let written = access(root, DEVELOPER)
        .update_item(
            &item.id,
            Patch {
                title: Some("B".into()),
                status: Some("closed".into()),
                assignees: Some(vec![DEVELOPER.into()]),
                ..Patch::default()
            },
            None,
            None,
            None,
        )
        .unwrap();
    assert!(written.changed);
    assert_eq!(written.denied, ["status", "assignees"]);
    assert_eq!(written.item.title, "B");
    assert_eq!(written.item.status, "new");
    assert!(written.item.assignees.is_empty());
}

#[test]
fn the_status_a_validity_brings_passes_the_same_gate() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let mut item = stored(root, "SH-0001-AA", "A");
    item.item_type = ItemType::Decision;
    update_item(root, &item).unwrap();
    let accept = Patch {
        validity: Some(Some("accepted".into())),
        ..Patch::default()
    };
    let plugin = access(root, DEVELOPER);
    let written = plugin
        .update_item(&item.id, accept.clone(), None, None, None)
        .unwrap();
    assert_eq!(written.item.status, "closed");
    assert_eq!(written.item.validity.as_deref(), Some("accepted"));

    let reopened = plugin
        .update_item(
            &item.id,
            Patch {
                status: Some("open".into()),
                ..accept.clone()
            },
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(reopened.item.status, "open");
    assert_eq!(reopened.item.validity.as_deref(), Some("proposed"));

    gate(root, "open -> closed");
    let refused = plugin
        .update_item(&item.id, accept, None, None, None)
        .unwrap();
    assert!(!refused.changed);
    assert_eq!(refused.denied, ["validity"]);
    let kept = load_item(root, &item.id).unwrap();
    assert_eq!(kept.status, Status::Open);
    assert_eq!(kept.validity, Some(Validity::Proposed));
}

#[test]
fn the_log_names_who_moved_the_item_in_the_other_tool() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let item = stored(root, "SH-0001-AA", "A");
    let plugin = access(root, DEVELOPER);
    let to = |status: &str| Patch {
        status: Some(status.into()),
        ..Patch::default()
    };
    plugin
        .update_item(&item.id, to("open"), None, None, Some(MANAGER))
        .unwrap();
    plugin
        .update_item(&item.id, to("closed"), None, None, Some("dora@example.com"))
        .unwrap();
    let moves: Vec<String> = logged(root)
        .into_iter()
        .filter(|(kind, _, _)| kind == "item.status_changed")
        .map(|(_, details, _)| details)
        .collect();
    assert_eq!(
        moves,
        [
            "new -> open (by anna@example.com)".to_string(),
            "open -> closed".to_string()
        ]
    );

    let changes = plugin.status_changes(FAR_PAST).unwrap();
    let seen: Vec<(&str, &str)> = changes
        .iter()
        .map(|change| (change.item.as_str(), change.to.as_str()))
        .collect();
    assert_eq!(seen, [(&*item.id, "open"), (&*item.id, "closed")]);
    let last = &changes[1].at;
    assert_eq!(
        plugin.status_changes(last).unwrap(),
        changes
            .iter()
            .filter(|change| change.at >= *last)
            .cloned()
            .collect::<Vec<_>>()
    );
    assert!(plugin.status_changes(FAR_FUTURE).unwrap().is_empty());
    assert!(matches!(
        plugin.status_changes("yesterday"),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn a_comment_keeps_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let item = stored(root, "SH-0001-AA", "A");
    let plugin = access(root, DEVELOPER);
    let first = plugin.add_comment(&item.id, "Hello", None).unwrap();
    let second = plugin.add_comment(&item.id, "Hello", None).unwrap();
    assert_ne!(first.id, second.id);
    assert_eq!(first.author.as_deref(), Some(PLUGIN));
    let mut kept = load_item(root, &item.id).unwrap();
    kept.comments[0].text = "Hello again".into();
    update_item(root, &kept).unwrap();
    let comments = plugin.comments(&item.id).unwrap();
    assert_eq!(comments[0].id, first.id);
    assert_eq!(comments[0].text, "Hello again");
    assert_eq!(comments[1], second);
    assert!(matches!(
        plugin.add_comment(&item.id, " ", None),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn an_encrypted_item_says_nothing_but_that_it_is_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let item = stored(root, "SH-0001-AA", "Secret plan");
    let file = find_item_file(root, &item.id).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}crypt_zone: team\n")).unwrap();
    let plugin = access(root, DEVELOPER);
    assert!(plugin.items().unwrap().is_empty());
    assert_eq!(plugin.encrypted_items().unwrap(), [item.id.as_str()]);
    for answer in [
        plugin.comments(&item.id).map(|_| ()),
        plugin.add_comment(&item.id, "Hi", None).map(|_| ()),
        plugin
            .update_item(&item.id, titled("B"), None, None, None)
            .map(|_| ()),
        plugin.comments("SH-JOB-0001-AA").map(|_| ()),
    ] {
        assert!(matches!(answer, Err(Error::NotFound(_))), "{answer:?}");
    }
}

#[test]
fn an_item_encrypted_later_differs_from_a_deleted_one_with_and_without_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let mut secret = stored(root, "SH-0001-AA", "Secret plan");
    let deleted = stored(root, "SH-0002-BB", "Old plan");
    stored(root, "SH-0003-CC", "Garden");
    let plugin = access(root, DEVELOPER);
    assert!(plugin.encrypted_items().unwrap().is_empty());
    let before = plugin.state_id();

    set_active_zone_keys([("team".to_string(), [7; 32])].into());
    secret.crypt_zone = Some("team".into());
    update_item(root, &secret).unwrap();
    std::fs::remove_file(find_item_file(root, &deleted.id).unwrap()).unwrap();

    assert_ne!(plugin.state_id(), before);
    let file = find_item_file(root, &secret.id).unwrap();
    let bytes = std::fs::read(file).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("Secret plan"));
    for key_is_here in [true, false] {
        if !key_is_here {
            clear_active_zone_keys();
        }
        assert_eq!(plugin.encrypted_items().unwrap(), [secret.id.as_str()]);
        let items = plugin.items().unwrap();
        let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, ["SH-0003-CC"]);
        assert!(matches!(
            plugin.comments(&secret.id),
            Err(Error::NotFound(_))
        ));
    }
}

#[test]
fn the_state_changes_with_the_project_and_only_then() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let plugin = access(root, MANAGER);
    let mut seen = vec![plugin.state_id()];
    assert_eq!(plugin.state_id(), seen[0]);
    let item = plugin.create_item(titled("A"), None).unwrap();
    seen.push(plugin.state_id());
    plugin.add_comment(&item.id, "Hi", None).unwrap();
    seen.push(plugin.state_id());
    plugin.create_milestone("Beta").unwrap();
    seen.push(plugin.state_id());
    let mut project = load_project(root).unwrap();
    project.name = "Another shop".into();
    save_project(root, &project).unwrap();
    seen.push(plugin.state_id());
    plugin.items().unwrap();
    assert_eq!(Some(&plugin.state_id()), seen.last());
    let count = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), count);
}

#[test]
fn the_members_are_people_and_ai_members() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let members = access(root, READER).members().unwrap();
    let mut ids: Vec<&str> = members.iter().map(|member| member.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, [MANAGER, DEVELOPER, READER]);
    assert!(members
        .iter()
        .all(|member| member.email.as_ref() == Some(&member.id)));
}

#[test]
fn called_by_an_ai_member_the_smaller_rights_hold() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    with_plugin(root);
    let item = stored(root, "SH-0001-AA", "A");
    let for_anna = acting_for(root, &Person::new(MANAGER));
    let mut project = load_project(root).unwrap();
    project
        .register_member(
            "claude",
            joy_core::model::project::Member::ai(caps(&[Capability::Implement])),
        )
        .unwrap();
    save_project(root, &project).unwrap();
    let asked_by = |person: &str, job: Option<&str>| {
        let mut caller = Identity::new("claude", Some(person.into()), true);
        caller.job = job.map(str::to_string);
        CheckoutAccess::new(root, for_anna.clone()).called_by(caller)
    };
    let answer = asked_by(MANAGER, None).create_item(titled("B"), None);
    assert!(matches!(answer, Err(Error::Denied(_))), "{answer:?}");
    for (caller, reason) in [
        (asked_by(DEVELOPER, None), "do not act for the same person"),
        (
            asked_by(MANAGER, Some("SH-JOB-0001-AA")),
            "this session is for job SH-JOB-0001-AA",
        ),
    ] {
        match caller.add_comment(&item.id, "Hi", None) {
            Err(Error::Denied(why)) => assert!(why.contains(reason), "{why}"),
            other => panic!("{other:?}"),
        }
    }
}
