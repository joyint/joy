// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Migrations applied to project.yaml on read. Adding one: drop
//! `m_<yyyy_mm>_<slug>.rs` next to this file and chain its `migrate` in
//! [`apply`]. Removing one: delete the file and the chain entry.

mod m_2026_04_rename_auth_fields;
mod m_2026_07_adapter_tool_names;
mod m_2026_07_ai_member_adapter;
mod m_2026_10_ai_member_names;

use serde_yaml_ng::Value;

/// Run every project.yaml migration in order; returns the value and whether any
/// changed (callers use the flag to decide on a deprecation warning).
pub fn apply(value: Value) -> (Value, bool) {
    let mut value = value;
    let mut changed = false;

    // First of all: the migrations after it see AI members by their
    // names, whatever the file still says.
    let (v, c) = m_2026_10_ai_member_names::migrate(value);
    value = v;
    changed |= c;

    let (v, c) = m_2026_04_rename_auth_fields::migrate(value);
    value = v;
    changed |= c;

    let (v, c) = m_2026_07_ai_member_adapter::migrate(value);
    value = v;
    changed |= c;

    let (v, c) = m_2026_07_adapter_tool_names::migrate(value);
    value = v;
    changed |= c;

    (value, changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_is_idempotent_on_already_migrated_yaml() {
        let yaml = r#"
members:
  alice@example.com:
    capabilities: all
    verify_key: aa
    kdf_nonce: bb
    enrollment_verifier: cc
    ai_delegations:
      claude:
        delegation_verifier: dd
        created: 2026-04-15T10:00:00Z
"#;
        let value: Value = serde_yaml_ng::from_str(yaml).unwrap();
        let (out, changed) = apply(value.clone());
        assert!(!changed, "no migration should run on current schema");
        assert_eq!(out, value);
    }

    #[test]
    fn apply_runs_on_legacy_yaml() {
        let yaml = r#"
members:
  alice@example.com:
    capabilities: all
    public_key: aa
    salt: bb
"#;
        let value: Value = serde_yaml_ng::from_str(yaml).unwrap();
        let (_out, changed) = apply(value);
        assert!(changed, "legacy schema should trigger migration");
    }
}
