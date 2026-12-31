// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Session-scoped Crypt context for read commands. They call
//! [`ensure_zone_keys`] before joy-core read paths: a no-op without Crypt
//! activity or wraps; otherwise it prompts for the passphrase, derives the
//! seed, unwraps every accessible zone and installs the keys in
//! [`joy_core::crypt`]'s thread-local context. Keys live only for the process.

use anyhow::Result;
use joy_core::context::Context;

/// Loads the project [`Context`] and installs zone keys, so reads and writes of
/// Crypt items succeed without each command calling [`ensure_zone_keys`].
/// Plaintext-only projects skip the prompt.
pub fn load_context() -> Result<Context> {
    let ctx = Context::load()?;
    ensure_zone_keys()?;
    Ok(ctx)
}

/// Populates `joy_core::crypt`'s thread-local zone-key context for the active
/// member. Idempotent: returns when keys are installed or no wraps exist.
///
/// Two unwrap paths:
/// - Human: `members.<email>.crypt_wraps[zone]` with the passphrase-derived
///   seed.
/// - AI Tool session with `--crypt` scope:
///   `crypt.zones[zone].delegations[ai-member][operator]` with the delegation
///   private key in `JOY_SESSION`; no AI prompt, the operator typed the
///   passphrase at token issuance.
pub fn ensure_zone_keys() -> Result<()> {
    if joy_core::crypt::has_active_zone_keys() {
        return Ok(());
    }

    let cwd = std::env::current_dir()?;
    let Some(root) = joy_core::store::find_project_root(&cwd) else {
        return Ok(());
    };
    let project = joy_core::store::load_project(&root)?;
    // Who acts is resolve_identity's answer: delegation session, then git
    // config, then forge account. The AI branch is taken because JOY_SESSION
    // named an AI member, not because git config spelled one.
    let Ok(member_key) = joy_core::identity::acting_member_key(&root) else {
        return Ok(());
    };
    let Some(member) = project.member_by_key(&member_key) else {
        return Ok(());
    };

    // AI Tool path: the delegation private key in JOY_SESSION unwraps zone keys
    // via the per-(operator, AI) wraps under
    // crypt.zones.<zone>.delegations.<ai>.<operator>. No passphrase prompt; the
    // operator authenticated at token issuance.
    if joy_core::model::project::is_ai_member(&member_key) {
        let env_value = match std::env::var("JOY_SESSION") {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };
        let Some((_, _, Some(delegation_priv))) =
            joy_core::auth::session::parse_session_env_full(&env_value)
        else {
            // No --crypt scope on this session; AI cannot unwrap zones.
            return Ok(());
        };
        let mut keys = std::collections::BTreeMap::new();
        for (zone_name, zone) in &project.crypt.zones {
            let Some(per_ai) = zone.delegations.get(&member_key) else {
                continue;
            };
            // Try each operator wrap: the AI session derives from one
            // specific operator's delegation, so only that operator's
            // wrap will unwrap. Walking is cheap (one or a few entries).
            for wrap_hex in per_ai.values() {
                if let Ok(zk) =
                    joy_crypt::zone::unwrap_for_member(wrap_hex, zone_name, &delegation_priv)
                {
                    keys.insert(zone_name.clone(), *zk.as_bytes());
                    break;
                }
            }
        }
        joy_core::crypt::set_active_zone_keys(keys);
        return Ok(());
    }

    if member.crypt_wraps.is_empty() {
        return Ok(());
    }

    // Pre-check: if no item in the project is actually encrypted (and no
    // plaintext item carries a crypt_zone marker pointing at one of our wrapped
    // zones), unwrapping serves no purpose. Skip the prompt entirely.
    let metas = joy_core::items::list_item_metadata(&root).unwrap_or_default();
    let any_relevant_encrypted = metas.iter().any(|m| {
        m.zone()
            .map(|z| member.crypt_wraps.contains_key(z))
            .unwrap_or(false)
    });
    if !any_relevant_encrypted {
        return Ok(());
    }

    // The auth gate: this terminal's session brings the seed without a
    // question, else the passphrase (flag, stdin, or asked), which then makes
    // the session.
    let unlocked = crate::auth_gate::unlock(&root, &project, &member_key)?;
    let mut keys = std::collections::BTreeMap::new();
    for (zone, wrap_hex) in &member.crypt_wraps {
        if let Ok(zk) = joy_crypt::zone::unwrap_for_member(wrap_hex, zone, &unlocked.seed) {
            keys.insert(zone.clone(), *zk.as_bytes());
        }
    }
    joy_core::crypt::set_active_zone_keys(keys);
    Ok(())
}
