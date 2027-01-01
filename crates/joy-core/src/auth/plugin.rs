// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Plugin members: a plugin that creates and changes items is a project member
//! named by the plugin's id, with a fixed set of capabilities and never manage.
//!
//! A person with the manage capability adds and signs it ([`super::vouch`]) and
//! removes it. It acts only on behalf of a person who delegated to it
//! ([`super::issue::plugin_token`]), and its identity is that person's token,
//! checked against the project as it stands ([`identity`]).

use std::path::Path;

use chrono::Utc;

use super::issue::Operator;
use super::{redeem, session, token, vouch};
use crate::error::JoyError;
use crate::guard::{Action, Guard};
use crate::identity::Identity;
use crate::model::item::Capability;
use crate::model::project::{AiDelegationEntry, Member, MemberCapabilities, MemberKind, Project};
use crate::store;

/// What every plugin member may do: the work on items, creating and assigning
/// them.
pub const CAPABILITIES: &[Capability] = &[
    Capability::Conceive,
    Capability::Plan,
    Capability::Design,
    Capability::Implement,
    Capability::Test,
    Capability::Review,
    Capability::Document,
    Capability::Create,
    Capability::Assign,
];

/// Whether the project keeps its members in a way that can hold a plugin. The
/// error is the sentence a person reads otherwise.
pub fn fits(project: &Project) -> Result<(), String> {
    if project.members_say_their_type() {
        Ok(())
    } else {
        Err(crate::migrations::needs_an_update(
            "A plugin that changes items",
        ))
    }
}

/// Whether `id` can name a plugin member: lower-case letters, digits and
/// hyphens, starting with a letter.
pub fn check_id(id: &str) -> Result<(), String> {
    let plain = id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if plain {
        Ok(())
    } else {
        Err(format!("{id} is not the id of a plugin"))
    }
}

/// A plugin member as it is added, before anybody has signed for it.
pub fn new_member() -> Member {
    Member::of_kind(
        MemberKind::Plugin,
        MemberCapabilities::Specific(
            CAPABILITIES
                .iter()
                .map(|c| (*c, Default::default()))
                .collect(),
        ),
    )
}

/// The plugin members of the project, by their ids.
pub fn plugins(project: &Project) -> Vec<String> {
    project
        .members()
        .filter(|(_, member)| member.kind == MemberKind::Plugin)
        .map(|(key, _)| key.clone())
        .collect()
}

/// Whether the plugin `id` is a member somebody stands behind. The reason comes
/// back as text.
pub fn active(project: &Project, id: &str) -> Result<(), String> {
    let member = project
        .member_by_key(id)
        .filter(|member| member.kind == MemberKind::Plugin)
        .ok_or_else(|| {
            format!(
                "{id} is not active in this project: a member with the manage capability \
                 has to add it first"
            )
        })?;
    vouch::verify_plugin(project, id, member)
}

/// Whether the plugin `id` can be added to the project: false where it is a
/// member already.
pub fn can_be_added(project: &Project, id: &str) -> Result<bool, String> {
    fits(project)?;
    check_id(id)?;
    match project.member_by_key(id) {
        None => Ok(true),
        Some(member) if member.kind == MemberKind::Plugin => Ok(false),
        Some(_) => Err(format!(
            "{id} is the name of another member of this project"
        )),
    }
}

/// Add the plugin `id` to the project at `root`, signed for by `manager`. False
/// where it is a member already.
pub fn add(root: &Path, manager: Operator<'_>, id: &str) -> Result<bool, JoyError> {
    let identity = manager.identity();
    Guard::load(root)?
        .check(&Action::ManageProject, &identity)
        .enforce(root, "project", &identity)?;
    let mut project = store::load_project(root)?;
    if !can_be_added(&project, id).map_err(JoyError::Other)? {
        return Ok(false);
    }
    let mut member = new_member();
    vouch::sign(
        &project,
        manager.member_key,
        manager.keypair,
        id,
        &mut member,
        vouch::Occasion::New,
    );
    project.register_member(id, member)?;
    store::save_project(root, &project)?;
    Ok(true)
}

/// Remove the plugin `id` from the project at `root`, and with it every
/// delegation to it. False where it is no member.
pub fn remove(root: &Path, manager: &Identity, id: &str) -> Result<bool, JoyError> {
    Guard::load(root)?
        .check(&Action::ManageProject, manager)
        .enforce(root, "project", manager)?;
    let mut project = store::load_project(root)?;
    if !take_out(&mut project, id) {
        return Ok(false);
    }
    store::save_project(root, &project)?;
    Ok(true)
}

/// [`remove`] on a project in memory.
pub fn take_out(project: &mut Project, id: &str) -> bool {
    if project.member_by_key(id).map(|m| m.kind) != Some(MemberKind::Plugin) {
        return false;
    }
    project.remove_member(id);
    let people: Vec<String> = project.member_keys().cloned().collect();
    for key in people {
        if let Some(person) = project.member_by_key_mut(&key) {
            person.drop_delegation(id);
        }
    }
    true
}

/// The plugin `id` acting for the person whose token `token_str` is. Refused
/// once the person or the plugin is no longer a member, or the delegation was
/// taken back.
pub fn identity(project: &Project, id: &str, token_str: &str) -> Result<Identity, JoyError> {
    active(project, id).map_err(JoyError::AuthFailed)?;
    let checked = redeem::check(project, &session::project_id_of(project), token_str)?;
    if checked.member != id {
        return Err(JoyError::AuthFailed(format!("this token is not for {id}")));
    }
    let person = project
        .member_key(&checked.claims.delegated_by)
        .filter(|key| project.kind_of(key) == MemberKind::Person)
        .ok_or_else(|| {
            JoyError::AuthFailed(format!("{id} acts only for a person of this project"))
        })?;
    Ok(Identity::new(id, Some(person.into()), true))
}

/// Take a delegation to the plugin `id` that `person` made elsewhere (a
/// browser): the token and the salt its key was derived with. True where the
/// project changed and has to be saved.
pub fn accept(
    project: &mut Project,
    id: &str,
    person: &str,
    salt: &str,
    token_str: &str,
) -> Result<bool, JoyError> {
    let verifier = token::decode_token(token_str)?.delegation_public_key;
    let mut with_entry = project.clone();
    let member = with_entry
        .member_by_key_mut(person)
        .ok_or_else(|| JoyError::AuthFailed("the token's person is not a member".into()))?;
    let new = member
        .delegation_to(id)
        .is_none_or(|entry| entry.delegation_verifier != verifier);
    if new {
        super::Salt::from_hex(salt)?;
        member.put_delegation(
            id,
            AiDelegationEntry {
                delegation_verifier: verifier,
                delegation_salt: Some(salt.to_string()),
                created: Utc::now(),
                rotated: None,
                grant: None,
                model: None,
            },
        );
    }
    let acting = identity(&with_entry, id, token_str)?;
    if project.member_key(person).as_deref() != Some(acting.person().id()) {
        return Err(JoyError::AuthFailed(
            "the token was made by another person".into(),
        ));
    }
    if new {
        *project = with_entry;
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_is_named_by_a_plain_id() {
        for id in ["msplanner", "azure-devops", "tool2"] {
            check_id(id).unwrap();
        }
        for id in [
            "",
            "MsPlanner",
            "2tool",
            "a.b",
            "a@example.com",
            "a b",
            "a|b",
        ] {
            assert!(check_id(id).is_err(), "{id}");
        }
    }

    #[test]
    fn a_plugin_works_on_items_and_never_manages() {
        let member = new_member();
        for capability in [
            Capability::Implement,
            Capability::Review,
            Capability::Create,
            Capability::Assign,
        ] {
            assert!(member.has_capability(&capability), "{capability}");
        }
        for capability in [Capability::Manage, Capability::Delete, Capability::Jobs] {
            assert!(!member.has_capability(&capability), "{capability}");
        }
    }

    #[test]
    fn a_plugin_with_manage_is_not_registered_and_gets_no_work() {
        let mut project = Project::new("Shop".into(), Some("SH".into()));
        let all = Member::of_kind(MemberKind::Plugin, MemberCapabilities::All);
        let err = project
            .register_member("msplanner", all)
            .unwrap_err()
            .to_string();
        assert!(err.contains("never holds the manage"), "{err}");

        project.register_member("msplanner", new_member()).unwrap();
        let err = project.assignee("msplanner").unwrap_err();
        assert!(err.contains("is a plugin"), "{err}");
        assert!(!project.is_ai("msplanner"));
        assert_eq!(plugins(&project), vec!["msplanner".to_string()]);
    }

    #[test]
    fn a_project_from_before_the_member_files_asks_for_the_update() {
        let project = Project::new("Shop".into(), Some("SH".into()));
        assert_eq!(
            can_be_added(&project, "msplanner").unwrap_err(),
            "A plugin that changes items needs an update of this project."
        );
    }
}
