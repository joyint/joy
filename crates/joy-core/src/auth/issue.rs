// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Issuing a delegation token for a host that holds the person's open identity.
//!
//! An AI member gets one from a person who may manage the project, for a limited
//! time ([`ai_token`]). A plugin gets one from any member for themself, without
//! an expiry ([`plugin_token`]).
//!
//! The delegation's private key is never stored. Three cases:
//! - no entry yet: a fresh salt, the key derived from it, its public half and
//!   the salt written to the person's member entry;
//! - an entry with a salt: the key derived again and checked against the entry,
//!   nothing written;
//! - an entry without a salt, or one made with another identity: an AI member
//!   gets no token until its delegation is rotated, a plugin a fresh delegation.

use std::path::Path;

use chrono::{Duration, Utc};

use super::{delegation, generate_salt, grants, plugin, session, token, IdentityKeypair, Salt};
use crate::error::JoyError;
use crate::guard::{Action, Guard};
use crate::identity::Identity;
use crate::member_ref::resolve_str;
use crate::model::project::{AiDelegationEntry, MemberKind, Project};
use crate::store;

/// A person whose identity is open: their member key as the project keeps it,
/// the key that signs, and the seed a delegation derives from.
#[derive(Clone, Copy)]
pub struct Operator<'a> {
    pub member_key: &'a str,
    pub keypair: &'a IdentityKeypair,
    pub seed: &'a [u8; 32],
}

impl Operator<'_> {
    /// The operator as the guard judges them.
    pub(super) fn identity(&self) -> Identity {
        Identity::new(self.member_key, None, true)
    }
}

/// The refusal for an id that is no AI member's: an AI member is known by its
/// name, so the sentence asks for no prefix.
pub fn not_an_ai_member(id: &str) -> String {
    format!(
        "{id} is not an AI member: an AI member is known by its name, \
         for example claude, and a person by an address"
    )
}

/// Issue a delegation token for the AI member `ai_member` in the name of
/// `operator`, who needs the manage capability.
pub fn ai_token(
    root: &Path,
    operator: Operator<'_>,
    ai_member: &str,
    ttl: Duration,
) -> Result<String, JoyError> {
    let mut project = store::load_project(root)?;
    if !project.is_ai(ai_member) {
        return Err(JoyError::Other(not_an_ai_member(ai_member)));
    }
    if !project.has_member_key(ai_member) {
        return Err(JoyError::Other(format!(
            "{ai_member} is not a registered project member. \
             Run `joy project member add {ai_member}`."
        )));
    }
    if !project.has_member_key(operator.member_key) {
        return Err(not_registered(operator.member_key));
    }
    let identity = operator.identity();
    Guard::load(root)?
        .check(&Action::ManageProject, &identity)
        .enforce(root, "project", &identity)?;

    let issued = issue(&mut project, operator, ai_member, Lasts::For(ttl))?;
    // The member's own key, which chats are sealed for. The first delegation
    // sets it, later ones leave it.
    let own_key = project
        .member_by_key_mut(ai_member)
        .filter(|member| member.verify_key.is_none());
    let sets_own_key = own_key.is_some();
    if let Some(member) = own_key {
        member.verify_key = Some(issued.verifier);
    }
    if issued.new_entry || sets_own_key {
        store::save_project(root, &project)?;
    }
    Ok(issued.token)
}

/// Issue a delegation token for the plugin `plugin_id` in the name of
/// `operator`, a person of the project who delegates for themself. It holds as
/// long as the person is a member and the plugin is one.
pub fn plugin_token(
    root: &Path,
    operator: Operator<'_>,
    plugin_id: &str,
) -> Result<String, JoyError> {
    let mut project = store::load_project(root)?;
    plugin::active(&project, plugin_id).map_err(JoyError::Other)?;
    if project.kind_of(operator.member_key) != MemberKind::Person {
        return Err(JoyError::Other(format!(
            "only a person delegates to the plugin {plugin_id}"
        )));
    }
    let issued = issue(&mut project, operator, plugin_id, Lasts::WhileDelegated)?;
    if issued.new_entry {
        store::save_project(root, &project)?;
    }
    Ok(issued.token)
}

#[derive(Clone, Copy)]
enum Lasts {
    For(Duration),
    /// Until the delegation goes. An entry that no longer fits the person's
    /// identity is replaced.
    WhileDelegated,
}

struct Issued {
    token: String,
    /// The public half of the delegation key.
    verifier: String,
    /// The person's entry was made here and is not written yet.
    new_entry: bool,
}

fn not_registered(member_key: &str) -> JoyError {
    JoyError::Other(format!(
        "{} is not a registered project member.",
        resolve_str(member_key)
    ))
}

fn issue(
    project: &mut Project,
    operator: Operator<'_>,
    member: &str,
    lasts: Lasts,
) -> Result<Issued, JoyError> {
    let project_id = session::project_id_of(project);
    let delegator = project
        .member_by_key(operator.member_key)
        .ok_or_else(|| not_registered(operator.member_key))?;
    let grant = grants::token_grant(delegator, member);
    let entry = delegator
        .delegation_to(member)
        .map(|e| (e.delegation_verifier.clone(), e.delegation_salt.clone()));

    let derive = |salt: &Salt| {
        let seed = delegation::derive_delegation_seed(operator.seed, salt, &project_id, member);
        (seed, IdentityKeypair::from_seed(&seed))
    };
    let standing = match &entry {
        Some((verifier, Some(salt_hex))) => {
            let salt = Salt::from_hex(salt_hex)?;
            let (seed, keypair) = derive(&salt);
            (keypair.public_key().to_hex() == *verifier).then_some((salt, seed, keypair))
        }
        _ => None,
    };
    let new_entry = standing.is_none();
    let (salt, seed, keypair) = match (standing, &entry, lasts) {
        (Some(standing), _, _) => standing,
        (None, Some((_, None)), Lasts::For(_)) => {
            return Err(JoyError::Other(format!(
                "Cannot issue a new token for {member}.\n  \
                 Run:  joy auth delegation rotate {member}\n  \
                 Existing tokens keep working until their TTL expires."
            )));
        }
        (None, Some(_), Lasts::For(_)) => {
            return Err(JoyError::Other(format!(
                "Re-derived delegation key for {member} does not match the public key \
                 recorded in project.yaml. The salt or your identity may have been \
                 rotated since this checkout was last updated. Pull the latest \
                 project.yaml and retry, or run `joy auth delegation rotate {member}` to \
                 start a fresh delegation."
            )));
        }
        (None, _, _) => {
            let salt = generate_salt();
            let (seed, keypair) = derive(&salt);
            (salt, seed, keypair)
        }
    };
    let verifier = keypair.public_key().to_hex();
    let ttl = match lasts {
        Lasts::For(ttl) => Some(ttl),
        Lasts::WhileDelegated => None,
    };

    let token = token::create_token(
        token::TokenSigningKeys {
            delegator: operator.keypair,
            delegation: &keypair,
            delegation_seed: &seed,
        },
        token::TokenIssueParams {
            // The member key and never an address: an anonymous project keeps
            // no address outside its members file.
            ai_member: member,
            human: operator.member_key,
            project_id: &project_id,
            ttl,
            grant: Some(&grant),
            job: None,
        },
    );

    if new_entry {
        project
            .member_by_key_mut(operator.member_key)
            .ok_or_else(|| not_registered(operator.member_key))?
            .put_delegation(
                member,
                AiDelegationEntry {
                    delegation_verifier: verifier.clone(),
                    delegation_salt: Some(salt.to_hex()),
                    created: Utc::now(),
                    rotated: None,
                    grant: None,
                    model: None,
                },
            );
    }
    Ok(Issued {
        token: token::encode_token(&token),
        verifier,
        new_entry,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An AI member is known by its name and a person by an address: the
    /// refusal says that, and asks for no prefix.
    #[test]
    fn the_refusal_says_what_an_ai_member_is_known_by() {
        let refusal = not_an_ai_member("dev@example.com");
        assert_eq!(
            refusal,
            "dev@example.com is not an AI member: an AI member is known by its name, \
             for example claude, and a person by an address"
        );
        assert!(!refusal.contains("must start with"), "{refusal}");
    }
}
