// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Privacy-mode migration (ADR-042).
//!
//! Switches a project's *working* `.joy/` files between `open` (cleartext
//! e-mail) and `anonymous` (opaque ids + encrypted `members.yaml`). The switch
//! is one atomic, deliberate operation: it rekeys the member map, writes the
//! verifier and the encrypted members file, and rewrites every item and log so
//! no member e-mail remains in any working file. Switching back restores them.
//!
//! Git *commit history* is deliberately out of scope: old commits keep their
//! e-mails, which only a history rewrite could change. The guarantee here is
//! about the working tree.
//!
//! The migration requires the operator's unlocked identity seed (auth) and the
//! manage capability; both are enforced by the caller (`joy project set`).

use std::collections::BTreeMap;
use std::path::Path;

use joy_crypt::identity::{Keypair, PublicKey};

use crate::error::JoyError;
use crate::member_id::{email_tag, opaque_member_id};
use crate::members_file::{self, MemberInfo, MembersFile, MEMBERS_ZONE};
use crate::model::project::{Member, PrivacyMode};
use crate::model::Project;
use crate::store;
use joy_crypt::zone::{unwrap_for_member, wrap_for_member, ZoneKey};

/// Resolve the member-map key for a git e-mail, honoring the privacy mode. In
/// `open` mode the key is the e-mail itself; in `anonymous` mode it is the
/// opaque id whose stored `email_tag` verifies against the e-mail. Returns
/// `None` when the e-mail is not a member.
pub fn member_key_for_email(project: &Project, email: &str) -> Option<String> {
    project.member_key_for_email(email)
}

/// Direction two of the forge match: the PROJECT is keyed by an alias
/// (created under one). `resolve` is pure by contract, it attributes an
/// address from the address alone, so a member key the plugin attributes
/// to the acting forge account IS the actor's slot. joy-core only
/// compares what two answers say; whether anything is an alias stays the
/// plugin's judgement. Shared by [`member_key_for_email_or_forge`] (the
/// login path) and by the identity resolver's forge step, which used to
/// know direction one only and so lost a member the login had just found
/// (JOY-02AE-1A).
pub fn member_key_owned_by(
    project: &Project,
    spec: &'static crate::forge_plugins::ForgePluginSpec,
    ctx: &crate::forge_plugins::CallContext,
    acting: &crate::forge_plugins::ForgeIdentity,
) -> Option<String> {
    project
        .members()
        .filter(|(_, member)| member.kind == crate::model::project::MemberKind::Person)
        .map(|(key, _)| key)
        .find(|key| {
            crate::forge_plugins::resolve(spec, key, ctx).is_some_and(|owner| {
                match (&owner.user_id, &acting.user_id) {
                    // the numeric account id is the strongest join
                    (Some(a), Some(b)) => a == b,
                    _ => owner.login.is_some() && owner.login == acting.login,
                }
            })
        })
        .cloned()
}

/// [`member_key_for_email`] plus the forge fallback (JOY-0253-8A, epic
/// JOY-0251-AA): when the address resolves no member, the project's
/// responsible forge plugin is asked whether it means anything (a forge
/// alias address, JP-00BF-94); the plugin's candidate addresses are then
/// tried through the SAME resolution. joy-core holds no forge knowledge:
/// which plugin is responsible is a `claims` question over the remotes
/// (project.yaml `forge:` stays the operator override), and whether the
/// address is an alias is the plugin's judgement alone.
///
/// A project without remotes, without installed plugins, or whose
/// remotes nobody claims behaves EXACTLY like [`member_key_for_email`].
/// Successful resolutions are cached per (root, email) for the process;
/// misses are not, so adding the member later works without a restart.
pub fn member_key_for_email_or_forge(
    project: &Project,
    root: &std::path::Path,
    email: &str,
    facts: Option<&crate::forge_plugins::CallerFacts>,
) -> Option<String> {
    if let Some(key) = member_key_for_email(project, email) {
        return Some(key);
    }
    if email.trim().is_empty() {
        return None;
    }
    if let Some(hit) = forge_cache_get(root, email) {
        // still a member? (a removed member must not resurrect via cache)
        if project.member_by_key(&hit).is_some() {
            return Some(hit);
        }
    }
    let remotes = crate::vcs::default_vcs()
        .all_remotes(root)
        .unwrap_or_default();
    let ctx = crate::forge_plugins::CallContext::in_project(root)
        .with_facts(facts.cloned().unwrap_or_default());
    let spec = crate::forge_plugins::responsible_plugin(project.forge.as_deref(), &ctx, &remotes)?;
    let forge = crate::forge_plugins::acting_target(spec, &ctx, &remotes);
    let acting = crate::forge_plugins::identity(spec, forge.as_ref(), &ctx)?;
    // Direction one: the unresolved address belongs to the ACTOR (their
    // alias in the git config) and the plugin can vouch for their real
    // addresses — try those through the same resolution.
    if let Some(key) = member_key_for_any(project, &acting.emails) {
        forge_cache_put(root, email, &key);
        return Some(key);
    }
    // Direction two, shared with the identity resolver's forge step
    // (JOY-02AE-1A): the PROJECT is keyed by an alias.
    let key = member_key_owned_by(project, spec, &ctx, &acting)?;
    forge_cache_put(root, email, &key);
    Some(key)
}

/// The first candidate address that IS a member, through the one
/// resolution. THE shared rule of the identity model (docs "Joy
/// Identität"): hosts differ only in where the candidates come from —
/// locally the forge plugin vouches for them, on the platform the
/// account's verified address set does.
///
/// ENROLLED beats INVITED (operator find 2026-08-17, Roland's case):
/// when several of the candidates are member keys of the SAME person —
/// the real entry plus a stale, never-redeemed invitation under another
/// of their addresses — the entry with an identity key on record must
/// win. Candidate order is host- and database-dependent; without this
/// rule a keyless invitation slot can shadow the person's real
/// membership. A pending slot still resolves when it is the ONLY match
/// (the OTP-redemption posture depends on that).
pub fn member_key_for_any(project: &Project, candidates: &[String]) -> Option<String> {
    let mut invited_only: Option<String> = None;
    for candidate in candidates {
        let Some(key) = member_key_for_email(project, candidate) else {
            continue;
        };
        let enrolled = project
            .member_by_key(&key)
            .is_some_and(|m| m.verify_key.is_some());
        if enrolled {
            return Some(key);
        }
        invited_only.get_or_insert(key);
    }
    invited_only
}

/// [`member_key_for_any`] plus the forge fallback (JOY-0253-8A): for a
/// multi-address caller (a platform account). Tries every address
/// directly, then consults the responsible forge plugin with the first
/// address as the unresolved one.
pub fn member_key_for_addresses_or_forge(
    project: &Project,
    root: &std::path::Path,
    addresses: &[String],
    facts: Option<&crate::forge_plugins::CallerFacts>,
) -> Option<String> {
    if let Some(key) = member_key_for_any(project, addresses) {
        return Some(key);
    }
    let first = addresses.first()?;
    member_key_for_email_or_forge(project, root, first, facts)
}

/// Positive forge resolutions per process: (root, unresolved email) ->
/// member key. Positives only — a miss re-runs, so config fixes and
/// late member adds take effect without restarting a long-lived host.
fn forge_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<(std::path::PathBuf, String), String>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<(std::path::PathBuf, String), String>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn forge_cache_get(root: &std::path::Path, email: &str) -> Option<String> {
    forge_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(root.to_path_buf(), email.to_string()))
        .cloned()
}

fn forge_cache_put(root: &std::path::Path, email: &str, key: &str) {
    forge_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((root.to_path_buf(), email.to_string()), key.to_string());
}

/// The single source of a member's e-mail (the concept's `email_for`).
///
/// Open mode: the member-map key *is* the e-mail, returned as-is. Anonymous
/// mode: the e-mail lives only in the decrypted `members.yaml`, looked up by
/// the opaque id. Every consumer that needs a member's e-mail (attestation
/// verification, display, account matching) goes through here and is otherwise
/// oblivious to the privacy mode. Returns `None` when the member is unknown or,
/// in anonymous mode, when `members` is not available (locked).
pub fn email_for(
    project: &Project,
    member: &str,
    members: Option<&crate::members_file::MembersFile>,
) -> Option<String> {
    if project.privacy_mode() != PrivacyMode::Anonymous {
        return project.has_member_key(member).then(|| member.to_string());
    }
    members.and_then(|m| m.email_for(member).map(str::to_string))
}

/// The at-rest representation of a delegating operator for the audit trail.
///
/// `operator` is what the delegation token recorded as its `delegated_by`.
/// That is EITHER a cleartext e-mail, when a person typed one (`joy auth
/// token add --user`), OR the operator's at-rest member key, which is what
/// identity resolution answers with and what the
/// app's attested issuance always held. When an AI acts under that
/// delegation, the operator is recorded as the `delegated-by:` part of the
/// actor in items (`created_by`/`updated_by`), logs, and the commit
/// trailer, and in the signed claims of the session the token redeems to.
///
/// Both forms answer with the at-rest key: a key is already one, and an
/// address is resolved through the member map (in `open` mode the key IS
/// the address; in `anonymous` mode it is the opaque id, so no cleartext
/// e-mail is written into a committed file and `MemberRef` resolves it
/// back for an authorized viewer).
///
/// Returns `None` in anonymous mode when the operator is not a resolvable
/// member, so a cleartext e-mail is never written even as a fallback
/// (ADR-042). Accepting the key form is what keeps that `None` for the
/// cases it was written for: an anonymous project used to land here with
/// its own opaque id, no address matched it, and the session was minted
/// with no operator at all, which the F2 check then refused.
pub fn delegated_by_at_rest(project: &Project, operator: &str) -> Option<String> {
    if project.has_member_key(operator) {
        return Some(operator.to_string());
    }
    match project.member_key_for_email(operator) {
        Some(key) => Some(key),
        None if project.privacy_mode() == PrivacyMode::Anonymous => None,
        None => Some(operator.to_string()),
    }
}

fn io_err(ctx: &str, e: std::io::Error) -> JoyError {
    JoyError::Other(format!("{ctx}: {e}"))
}

/// GDPR Art. 17 erasure: remove a member's e-mail and name from the encrypted
/// `members.yaml` and re-encrypt, severing the id -> PII resolution. The opaque
/// id, the `email_tag` verifier and the whole audit trail in the versioned
/// files are deliberately left intact (Art. 17(3): the audit trail rests on a
/// legitimate interest). After this, no Joy output can resolve that id to a
/// person. Anonymous mode only; needs an operator seed with members.yaml access.
/// Returns whether an entry was actually removed.
pub fn erase_member(
    root: &Path,
    project: &Project,
    operator_seed: &[u8; 32],
    target_id: &str,
) -> Result<bool, JoyError> {
    if project.privacy_mode() != PrivacyMode::Anonymous {
        return Err(JoyError::Other(
            "erasure applies only to anonymous projects".into(),
        ));
    }
    let operator_vk = Keypair::from_seed(operator_seed).public_key().to_hex();
    let wrap = project
        .member_values()
        .find(|m| m.verify_key.as_deref() == Some(operator_vk.as_str()))
        .and_then(|m| m.members_wrap.clone())
        .ok_or_else(|| JoyError::Other("operator has no members.yaml access wrap".into()))?;
    let zone_key = unwrap_for_member(&wrap, MEMBERS_ZONE, operator_seed)?;
    let mut mf = members_file::read(root, &zone_key)?;
    let removed = mf.members.remove(target_id).is_some();
    if removed {
        members_file::write(root, &zone_key, &mf)?;
    }
    Ok(removed)
}

/// Replace each `from -> to` in one pass over the text: the leftmost
/// match wins, and the longest where several start at the same place, so
/// an address is never replaced inside a longer one (`anna@` in
/// `hanna@`). No look at the characters around a match: an address stands
/// next to anything in a text, also right behind a YAML escape like `\n`,
/// and one left standing would be cleartext in an anonymous project.
/// `None` when nothing matched.
fn replace_all(content: &str, replacements: &[(String, String)]) -> Option<String> {
    // Each entry with the place of its next match at or after `pos`.
    let mut next: Vec<(usize, &str, &str)> = replacements
        .iter()
        .filter(|(from, _)| !from.is_empty())
        .filter_map(|(from, to)| Some((content.find(from.as_str())?, from.as_str(), to.as_str())))
        .collect();
    if next.is_empty() {
        return None;
    }
    next.sort_by_key(|(_, from, _)| std::cmp::Reverse(from.len()));
    let mut out = String::with_capacity(content.len());
    let mut pos = 0;
    while let Some(&first) = next.iter().min_by_key(|(at, _, _)| *at) {
        let mut hit = first;
        // Behind a backslash the first letter may belong to an escape:
        // `\nanna@` is anna on a new line, not nanna, when both exist.
        let before = &content[pos..hit.0];
        let backslashes = before.len() - before.trim_end_matches('\\').len();
        if backslashes % 2 == 1 {
            if let Some(&inner) = next.iter().find(|(at, _, _)| *at == first.0 + 1) {
                hit = inner;
            }
        }
        let (at, from, to) = hit;
        out.push_str(&content[pos..at]);
        out.push_str(to);
        pos = at + from.len();
        next.retain_mut(|(at, from, _)| {
            if *at < pos {
                match content[pos..].find(*from) {
                    Some(offset) => *at = pos + offset,
                    None => return false,
                }
            }
            true
        });
    }
    out.push_str(&content[pos..]);
    Some(out)
}

/// Replace each `from -> to` in a single text file, if present.
fn rewrite_file(path: &Path, replacements: &[(String, String)]) -> Result<(), JoyError> {
    if !path.exists() {
        return Ok(());
    }
    let content = std::fs::read_to_string(path).map_err(|e| io_err("read", e))?;
    if let Some(content) = replace_all(&content, replacements) {
        std::fs::write(path, content).map_err(|e| io_err("write", e))?;
    }
    Ok(())
}

/// [`rewrite_file`] for a project.yaml that lists member files: the rest
/// of the file may name people (a crypt zone records who delegated to
/// which AI member), the list under `members` names files, and a file
/// keeps its name whichever way the project is switched.
pub(crate) fn rewrite_project_keeping_the_member_list(
    path: &Path,
    replacements: &[(String, String)],
) -> Result<(), JoyError> {
    use serde_yaml_ng::Value;
    let read = || -> Result<Value, JoyError> {
        let content = std::fs::read_to_string(path).map_err(|e| io_err("read", e))?;
        Ok(serde_yaml_ng::from_str(&content)?)
    };
    let list = read()?.get("members").cloned();
    rewrite_file(path, replacements)?;
    let mut value = read()?;
    if let (Some(map), Some(list)) = (value.as_mapping_mut(), list) {
        map.insert("members".into(), list);
    }
    std::fs::write(path, serde_yaml_ng::to_string(&value)?).map_err(|e| io_err("write", e))
}

/// Replace each `from -> to` across every `*.<ext>` file in `dir`.
pub(crate) fn rewrite_dir(
    dir: &Path,
    ext: &str,
    replacements: &[(String, String)],
) -> Result<(), JoyError> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir).map_err(|e| io_err("read_dir", e))? {
        let path = entry.map_err(|e| io_err("read_dir entry", e))?.path();
        if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            rewrite_file(&path, replacements)?;
        }
    }
    Ok(())
}

/// Rewrite project.yaml, all items, and all logs with the given substitutions.
/// Used to scrub residual e-mails (attestation `attester` / `signed_fields`,
/// item `created_by` / `assignees` / comment authors, log actors) on switch in,
/// and to restore them on switch out.
fn rewrite_working_tree(
    root: &Path,
    project: &Project,
    replacements: &[(String, String)],
) -> Result<(), JoyError> {
    let joy = store::joy_dir(root);
    let project_file = joy.join(store::PROJECT_FILE);
    if project.member_layout() == crate::model::project::MemberLayout::InProject {
        rewrite_file(&project_file, replacements)?;
    } else {
        rewrite_project_keeping_the_member_list(&project_file, replacements)?;
    }
    rewrite_dir(&joy.join(store::ITEMS_DIR), "yaml", replacements)?;
    rewrite_logs(root, replacements)
}

/// The log in every layout: old day files, writer files in the day
/// directories, flush files. Their checksums cover the actors, so every
/// file is sealed again afterwards: flush files take the name of their
/// new content and the `previous` links follow (JOY-02FF-73).
fn rewrite_logs(root: &Path, replacements: &[(String, String)]) -> Result<(), JoyError> {
    let logs = store::joy_dir(root).join(store::LOG_DIR);
    if !logs.exists() {
        return Ok(());
    }
    rewrite_dir(&logs, "log", replacements)?;
    rewrite_dir(&logs, "yaml", replacements)?;
    for entry in std::fs::read_dir(&logs).map_err(|e| io_err("read_dir", e))? {
        let path = entry.map_err(|e| io_err("read_dir entry", e))?.path();
        if path.is_dir() {
            rewrite_dir(&path, "yaml", replacements)?;
        }
    }
    crate::event_log::files::reseal(root)?;
    Ok(())
}

/// Who signed for a member is named by member id, and the ids of people
/// have just changed: name them by the new one (`renamed` is old to new).
fn rename_signers(members: &mut BTreeMap<String, Member>, renamed: &[(String, String)]) {
    let new_id = |old: &str| {
        renamed
            .iter()
            .find(|(from, _)| from == old)
            .map(|(_, to)| to.as_str().into())
    };
    for member in members.values_mut() {
        if let Some(origin) = &mut member.origin {
            if let Some(id) = new_id(origin.attester.id()) {
                origin.attester = id;
            }
        }
        if let Some(granted) = &mut member.granted {
            if let Some(id) = new_id(granted.by.id()) {
                granted.by = id;
            }
        }
    }
}

/// Switch a project from `open` to `anonymous`.
///
/// `operator_seed` is the unlocked identity seed of the manage member running
/// the switch; it grants every member access to the members.yaml zone key.
/// Returns the `(email, opaque_id)` pairs that were anonymized.
pub fn switch_to_anonymous(
    root: &Path,
    project: &mut Project,
    operator_seed: &[u8; 32],
) -> Result<Vec<(String, String)>, JoyError> {
    if project.privacy_mode() == PrivacyMode::Anonymous {
        return Err(JoyError::Other("project is already anonymous".into()));
    }

    let operator_pk = Keypair::from_seed(operator_seed).public_key();
    let zone_key = ZoneKey::generate();

    let mut renamed: Vec<(String, String)> = Vec::new();
    let mut new_members: BTreeMap<String, Member> = BTreeMap::new();
    let mut mf = MembersFile::default();
    let in_files = project.member_layout() == crate::model::project::MemberLayout::Files;

    // From a copy: a member that cannot be switched leaves the project
    // as it was.
    for (key, mut member) in project.member_map().clone() {
        if member.kind != crate::model::project::MemberKind::Person {
            // AI or platform member: keep name and entry as-is.
            new_members.insert(key, member);
            continue;
        }
        let email = key;
        let verify_key = member.verify_key.clone().ok_or_else(|| {
            JoyError::Other(format!(
                "member {} has no verify_key; run joy auth init first",
                crate::member_ref::resolve_str(&email)
            ))
        })?;
        let kdf_nonce = member.kdf_nonce.clone().ok_or_else(|| {
            JoyError::Other(format!(
                "member {} has no kdf_nonce",
                crate::member_ref::resolve_str(&email)
            ))
        })?;

        // With member files the id a person is known by from here on is
        // the one their file already has: random, derived from nothing
        // (JI-019D-46). A project from before derives it from the key.
        let id = match (&member.file_id, in_files) {
            (Some(file_id), true) => file_id.clone(),
            _ => opaque_member_id(&verify_key).map_err(|e| {
                JoyError::Other(format!(
                    "bad verify_key for {}: {e}",
                    crate::member_ref::resolve_str(&email)
                ))
            })?,
        };
        let verifier = email_tag(&email, &kdf_nonce)
            .map_err(|e| JoyError::Other(format!("bad kdf_nonce for {email}: {e}")))?;

        let recipient_pk = PublicKey::from_hex(&verify_key)?;
        let wrap = wrap_for_member(
            &zone_key,
            MEMBERS_ZONE,
            operator_seed,
            &operator_pk,
            &recipient_pk,
        );

        member.email_tag = Some(verifier);
        member.members_wrap = Some(wrap);

        mf.members.insert(
            id.clone(),
            MemberInfo {
                email: email.clone(),
                name: None,
            },
        );
        renamed.push((email, id.clone()));
        new_members.insert(id, member);
    }

    rename_signers(&mut new_members, &renamed);
    project.replace_members(new_members);
    project.set_privacy_mode(Some(PrivacyMode::Anonymous));

    // Persist the structural changes, then scrub residual e-mails (attestation
    // fields in project.yaml, item bodies, logs) by textual substitution.
    store::save_project(root, project)?;
    members_file::write(root, &zone_key, &mf)?;
    rewrite_working_tree(root, project, &renamed)?;

    Ok(renamed)
}

/// Switch a project from `anonymous` back to `open`.
///
/// `operator_seed` must belong to a member with a members.yaml wrap so the zone
/// key can be unwrapped and the e-mails recovered.
pub fn switch_to_open(
    root: &Path,
    project: &mut Project,
    operator_seed: &[u8; 32],
) -> Result<Vec<(String, String)>, JoyError> {
    if project.privacy_mode() != PrivacyMode::Anonymous {
        return Err(JoyError::Other("project is not anonymous".into()));
    }

    // Find the operator's own entry (its verify_key matches the seed) to get the
    // members.yaml wrap, then unwrap the zone key with the operator's seed.
    let operator_vk = Keypair::from_seed(operator_seed).public_key().to_hex();
    let wrap = project
        .member_values()
        .find(|m| m.verify_key.as_deref() == Some(operator_vk.as_str()))
        .and_then(|m| m.members_wrap.clone())
        .ok_or_else(|| JoyError::Other("operator has no members.yaml access wrap".into()))?;
    let zone_key = unwrap_for_member(&wrap, MEMBERS_ZONE, operator_seed)?;
    let mf = members_file::read(root, &zone_key)?;

    let mut renamed: Vec<(String, String)> = Vec::new();
    let mut new_members: BTreeMap<String, Member> = BTreeMap::new();

    for (key, mut member) in project.take_members() {
        if member.kind != crate::model::project::MemberKind::Person
            && !mf.members.contains_key(&key)
        {
            new_members.insert(key, member);
            continue;
        }
        match mf.email_for(&key) {
            Some(email) => {
                member.email_tag = None;
                member.members_wrap = None;
                renamed.push((key.clone(), email.to_string()));
                new_members.insert(email.to_string(), member);
            }
            None => {
                // Not in members.yaml (e.g. an AI member): keep as-is.
                new_members.insert(key, member);
            }
        }
    }

    rename_signers(&mut new_members, &renamed);
    project.replace_members(new_members);
    project.set_privacy_mode(None);

    store::save_project(root, project)?;
    // Remove the encrypted members file and restore e-mails in the working tree.
    let mp = members_file::members_path(root);
    if mp.exists() {
        std::fs::remove_file(&mp).map_err(|e| io_err("remove members.yaml", e))?;
    }
    rewrite_working_tree(root, project, &renamed)?;

    Ok(renamed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::project::MemberCapabilities;
    use joy_crypt::zone::looks_like_blob;

    /// Roland's constellation (operator find 2026-08-17): the account's
    /// address set contains BOTH a stale never-redeemed invitation and
    /// the person's real enrolled entry (an alias-keyed founder). The
    /// enrolled entry must win regardless of candidate order; a pending
    /// slot resolves only when it is the sole match.
    #[test]
    fn enrolled_member_beats_pending_invitation_regardless_of_order() {
        let mut project = Project::new("Test".into(), Some("T".into()));
        let mut founder = Member::person(MemberCapabilities::All);
        founder.verify_key = Some("aa".repeat(32));
        project
            .register_member("777+roland@users.noreply.github.com", founder)
            .unwrap();
        let mut invited = Member::person(MemberCapabilities::All);
        invited.enrollment_verifier = Some("salt:hash".into());
        project
            .register_member("roland@example.com", invited)
            .unwrap();

        // the pending slot FIRST in the candidate list — it must not shadow
        let candidates = [
            "roland@posteo.example".to_string(),
            "roland@example.com".to_string(),
            "777+roland@users.noreply.github.com".to_string(),
        ];
        assert_eq!(
            member_key_for_any(&project, &candidates).as_deref(),
            Some("777+roland@users.noreply.github.com")
        );

        // the pending slot alone still resolves (OTP posture depends on it)
        let only_invited = ["roland@example.com".to_string()];
        assert_eq!(
            member_key_for_any(&project, &only_invited).as_deref(),
            Some("roland@example.com")
        );
    }

    const EMAIL: &str = "test@example.com";
    const NONCE: &str = "8c1f00000000000000000000000000000000000000000000000000000000e4ab";

    fn setup(root: &Path, seed: &[u8; 32]) -> Project {
        let joy = store::joy_dir(root);
        std::fs::create_dir_all(joy.join(store::ITEMS_DIR)).unwrap();
        std::fs::create_dir_all(joy.join(store::LOG_DIR)).unwrap();

        let vk = Keypair::from_seed(seed).public_key().to_hex();
        let mut member = Member::person(MemberCapabilities::All);
        member.verify_key = Some(vk);
        member.kdf_nonce = Some(NONCE.to_string());

        let mut project = Project::new("Test".into(), Some("T".into()));
        project.register_member(EMAIL, member).unwrap();
        store::write_yaml_preserve(&joy.join(store::PROJECT_FILE), &project).unwrap();

        // An item assigned to the human, and a log line naming them.
        std::fs::write(
            joy.join(store::ITEMS_DIR).join("T-0001-x.yaml"),
            format!("id: T-0001\ntitle: x\nassignees:\n- member: {EMAIL}\ncreated_by: {EMAIL}\n"),
        )
        .unwrap();
        std::fs::write(
            joy.join(store::LOG_DIR).join("2026-06-11.log"),
            format!("2026-06-11T09:00:00Z T-0001 item.created [{EMAIL}]\n"),
        )
        .unwrap();
        // the new layout: flush files of closed days, the later linking
        // back to the earlier, and an open writer file
        for (next_day, at) in [
            ("2026-06-13", "2026-06-12T09:00:00.000Z"),
            ("2026-06-14", "2026-06-13T09:00:00.000Z"),
        ] {
            crate::event_log::files::append(root, at, "T-0001", "item.updated", EMAIL, None)
                .unwrap();
            crate::event_log::files::flush(root, next_day).unwrap();
        }
        crate::event_log::files::append(
            root,
            "2026-06-14T09:00:00.000Z",
            "T-0001",
            "item.updated",
            EMAIL,
            None,
        )
        .unwrap();
        assert!(crate::event_log::files::verify(root).unwrap().is_empty());

        project
    }

    fn files_under(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                out.extend(files_under(&p));
            } else {
                out.push(p);
            }
        }
        out
    }

    fn no_email_anywhere(root: &Path) -> bool {
        let joy = store::joy_dir(root);
        if std::fs::read_to_string(joy.join(store::PROJECT_FILE))
            .unwrap()
            .contains(EMAIL)
        {
            return false;
        }
        for dir in [store::ITEMS_DIR, store::LOG_DIR] {
            for p in files_under(&joy.join(dir)) {
                if std::fs::read(&p)
                    .unwrap()
                    .windows(EMAIL.len())
                    .any(|w| w == EMAIL.as_bytes())
                {
                    return false;
                }
            }
        }
        true
    }

    #[test]
    fn switch_round_trip_scrubs_then_restores_emails() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let seed = [7u8; 32];
        let mut project = setup(root, &seed);

        // Before: the e-mail is present.
        assert!(!no_email_anywhere(root));

        // Switch to anonymous: no e-mail anywhere, members.yaml is an encrypted blob.
        let renamed = switch_to_anonymous(root, &mut project, &seed).unwrap();
        assert_eq!(renamed.len(), 1);
        let id = renamed[0].1.clone();
        assert!(id.starts_with("m-"));
        assert!(
            no_email_anywhere(root),
            "no e-mail must remain after switch"
        );
        // sealed again: checksums, flush names and links agree
        assert_eq!(crate::event_log::files::verify(root).unwrap(), vec![]);
        let actors: Vec<String> = crate::event_log::read_all_events(root)
            .unwrap()
            .into_iter()
            .map(|e| e.user.id().to_string())
            .collect();
        assert_eq!(actors.len(), 4);
        assert!(actors.iter().all(|a| a == &id), "{actors:?}");
        assert!(members_file::exists(root));
        let raw = std::fs::read(members_file::members_path(root)).unwrap();
        assert!(looks_like_blob(&raw));
        // project.yaml now keyed by opaque id, carries email_tag.
        let pj: Project =
            store::read_yaml(&store::joy_dir(root).join(store::PROJECT_FILE)).unwrap();
        assert!(pj.has_member_key(&id));
        assert_eq!(pj.privacy_mode(), PrivacyMode::Anonymous);
        assert!(pj.member_by_key(&id).unwrap().email_tag.is_some());

        // Switch back: e-mails restored, members.yaml gone.
        switch_to_open(root, &mut project, &seed).unwrap();
        assert!(!no_email_anywhere(root), "e-mail must be restored");
        assert_eq!(crate::event_log::files::verify(root).unwrap(), vec![]);
        assert!(crate::event_log::read_all_events(root)
            .unwrap()
            .iter()
            .all(|e| e.user.id() == EMAIL));
        assert!(!members_file::exists(root));
        let pj2: Project =
            store::read_yaml(&store::joy_dir(root).join(store::PROJECT_FILE)).unwrap();
        assert!(pj2.has_member_key(EMAIL));
        assert_eq!(pj2.privacy_mode(), PrivacyMode::Open);
        assert!(pj2.member_by_key(EMAIL).unwrap().email_tag.is_none());
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    /// Every form an address stands in, against the replacement as it
    /// was before: without overlapping addresses the bytes are the same.
    #[test]
    fn replacing_addresses_that_do_not_overlap_gives_the_same_bytes() {
        let list = pairs(&[
            ("anna@corp.de", "m-aaaaaaaaaa"),
            ("bob+joy@corp.de", "m-bbbbbbbbbb"),
        ]);
        let text = "- member: anna@corp.de\nby: 'bob+joy@corp.de'\n\
            x: \"a\\nanna@corp.de\\tbob+joy@corp.de\"\n\
            [anna@corp.de delegated-by:bob+joy@corp.de] (anna@corp.de), anna@corp.de.\n\
            _anna@corp.de_ mailto:anna@corp.de anna@corp.deanna@corp.de Xanna@corp.de \u{e4}anna@corp.de";
        let mut before = text.to_string();
        for (from, to) in &list {
            before = before.replace(from.as_str(), to);
        }
        assert_eq!(replace_all(text, &list).unwrap(), before);
        assert_eq!(replace_all("nobody@corp.de", &list), None);
    }

    #[test]
    fn an_address_is_never_replaced_inside_a_longer_one() {
        let list = pairs(&[
            ("anna@corp.de", "m-1"),
            ("anna@corp.dev", "m-2"),
            ("hanna@corp.de", "m-3"),
            ("nanna@corp.de", "m-4"),
        ]);
        assert_eq!(
            replace_all(
                "hanna@corp.de anna@corp.de anna@corp.dev nanna@corp.de",
                &list
            )
            .unwrap(),
            "m-3 m-1 m-2 m-4"
        );
        // an escaped line break in a quoted scalar is not part of the name
        assert_eq!(
            replace_all(r#""a\nanna@corp.de \\nanna@corp.de""#, &list).unwrap(),
            r#""a\nm-1 \\m-4""#
        );
    }

    fn add_person(project: &mut Project, email: &str, seed: &[u8; 32]) {
        let mut member = Member::person(MemberCapabilities::All);
        member.verify_key = Some(Keypair::from_seed(seed).public_key().to_hex());
        member.kdf_nonce = Some(NONCE.to_string());
        project.register_member(email, member).unwrap();
    }

    #[test]
    fn switching_keeps_members_with_a_common_tail_apart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let seed = [7u8; 32];
        let mut project = setup(root, &seed);
        add_person(&mut project, "anna@corp.de", &[8u8; 32]);
        add_person(&mut project, "hanna@corp.de", &[9u8; 32]);
        let joy = store::joy_dir(root);
        store::write_yaml_preserve(&joy.join(store::PROJECT_FILE), &project).unwrap();
        let item = joy.join(store::ITEMS_DIR).join("T-0002-y.yaml");
        let log = joy.join(store::LOG_DIR).join("2026-06-10.log");
        let item_text = "id: T-0002\ntitle: y\nassignees:\n- member: hanna@corp.de\n\
            - member: anna@corp.de\ndescription: ask hanna@corp.de, then anna@corp.de.\n";
        let log_text = "2026-06-10T09:00:00Z T-0002 item.created [hanna@corp.de]\n\
            2026-06-10T09:01:00Z T-0002 item.updated [anna@corp.de]\n";
        std::fs::write(&item, item_text).unwrap();
        std::fs::write(&log, log_text).unwrap();

        let renamed = switch_to_anonymous(root, &mut project, &seed).unwrap();
        let id = |email: &str| renamed.iter().find(|(e, _)| e == email).unwrap().1.clone();
        let named = |text: &str| {
            text.replace("hanna@corp.de", &id("hanna@corp.de"))
                .replace("anna@corp.de", &id("anna@corp.de"))
        };
        assert_eq!(std::fs::read_to_string(&item).unwrap(), named(item_text));
        assert_eq!(std::fs::read_to_string(&log).unwrap(), named(log_text));

        switch_to_open(root, &mut project, &seed).unwrap();
        assert_eq!(std::fs::read_to_string(&item).unwrap(), item_text);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), log_text);
    }

    #[test]
    fn a_member_without_a_key_leaves_the_project_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let seed = [7u8; 32];
        let mut project = setup(root, &seed);
        project
            .register_member("zoe@corp.de", Member::person(MemberCapabilities::All))
            .unwrap();
        let before = serde_yaml_ng::to_string(&project).unwrap();
        assert!(switch_to_anonymous(root, &mut project, &seed).is_err());
        assert!(project.has_member_key(EMAIL) && project.has_member_key("zoe@corp.de"));
        assert_eq!(serde_yaml_ng::to_string(&project).unwrap(), before);
    }

    /// The delegating operator of a token is written down as a member
    /// KEY, whichever of the two forms the token recorded.
    ///
    /// The key form is the one an anonymous project hands in since
    /// identity resolution stopped reading git config,
    /// and it used to resolve to nothing: the address matcher
    /// cannot match an opaque id against itself, anonymous mode answers
    /// `None` rather than leak a fallback, and the session minted from
    /// the token therefore named no operator at all. The F2 check then
    /// refused that session on the AI's very next command, so an AI in an
    /// anonymous project could be given a token and still not act.
    #[test]
    fn a_delegating_operator_is_named_by_key_or_by_address() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let seed = [7u8; 32];
        let mut project = setup(root, &seed);

        // Open mode: the key IS the address, and both spellings of the
        // question are the same question.
        assert_eq!(
            delegated_by_at_rest(&project, EMAIL).as_deref(),
            Some(EMAIL)
        );

        let id = switch_to_anonymous(root, &mut project, &seed).unwrap()[0]
            .1
            .clone();

        // The at-rest key, which is what the CLI holds here now.
        assert_eq!(
            delegated_by_at_rest(&project, &id).as_deref(),
            Some(id.as_str()),
            "an operator named by their opaque id is that id"
        );
        // The address, which is what a token issued with `--user` carries.
        assert_eq!(
            delegated_by_at_rest(&project, EMAIL).as_deref(),
            Some(id.as_str()),
            "an operator named by address resolves to their opaque id"
        );
        // And a stranger still writes nothing, in either spelling: the
        // address must not be kept as a cleartext fallback (ADR-042).
        assert_eq!(delegated_by_at_rest(&project, "nobody@example.com"), None);
        assert_eq!(delegated_by_at_rest(&project, "m-notamember"), None);
    }
}
