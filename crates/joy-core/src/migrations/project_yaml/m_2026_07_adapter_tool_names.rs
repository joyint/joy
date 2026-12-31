// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Rename recorded adapter pins to tool names: the adapter id IS the tool name
//! (`vibe`, `claude`, `qwen`) everywhere (pin, registry row, container
//! JOY_ADAPTER, image routing). First-generation pins (`mistral-vibe`,
//! `claude-code`, `qwen-code`) are rewritten, including those backfilled in the
//! old spelling by `m_2026_07_ai_member_adapter` (frozen). The legacy -> tool
//! table is inlined ON PURPOSE: a migration records the spellings as they
//! stood, even if the live registry (joy-ai) drops its legacy list.

use serde_yaml_ng::Value;

/// The tool name behind a first-generation adapter id. Frozen by design; see
/// the module note. Anything else (already-migrated pins, `mock`, custom
/// values) is left exactly as recorded.
fn tool_name_for(adapter: &str) -> Option<&'static str> {
    match adapter {
        "claude-code" => Some("claude"),
        "qwen-code" => Some("qwen"),
        "mistral-vibe" => Some("vibe"),
        _ => None,
    }
}

pub fn migrate(mut value: Value) -> (Value, bool) {
    let mut changed = false;
    let Some(members) = value.get_mut("members").and_then(Value::as_mapping_mut) else {
        return (value, changed);
    };
    for (_, member) in members.iter_mut() {
        let Some(member) = member.as_mapping_mut() else {
            continue;
        };
        let Some(Value::String(recorded)) = member.get("adapter") else {
            continue;
        };
        let Some(tool) = tool_name_for(recorded) else {
            continue;
        };
        member.insert(Value::String("adapter".into()), Value::String(tool.into()));
        changed = true;
    }
    (value, changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaml(text: &str) -> Value {
        serde_yaml_ng::from_str(text).unwrap()
    }

    #[test]
    fn rewrites_every_first_generation_pin_to_its_tool_name() {
        let (out, changed) = migrate(yaml(
            r#"
members:
  claude:
    adapter: claude-code
  qwen:
    adapter: qwen-code
  vibe:
    adapter: mistral-vibe
"#,
        ));
        assert!(changed);
        let members = out.get("members").unwrap();
        for (member, tool) in [("claude", "claude"), ("qwen", "qwen"), ("vibe", "vibe")] {
            assert_eq!(
                members.get(member).unwrap().get("adapter").unwrap(),
                &Value::String(tool.into())
            );
        }
    }

    #[test]
    fn leaves_migrated_custom_and_absent_pins_alone_and_is_idempotent() {
        let source = r#"
members:
  vibe:
    adapter: vibe
  claude:
    adapter: something-custom
  mock:
    adapter: mock
  horst@example.com:
    capabilities: all
"#;
        let (out, changed) = migrate(yaml(source));
        assert!(!changed, "nothing in the old spelling: nothing to do");
        let (_again, changed_again) = migrate(out);
        assert!(!changed_again, "idempotent");
    }

    #[test]
    fn composes_with_the_frozen_backfill() {
        // The backfill (frozen) writes the OLD spelling for members that
        // never carried a pin; this migration renames it in the same
        // apply() pass, so a fresh read serves tool names either way.
        let (backfilled, _) = super::super::m_2026_07_ai_member_adapter::migrate(yaml(
            r#"
members:
  vibe:
    capabilities: all
"#,
        ));
        let (out, changed) = migrate(backfilled);
        assert!(changed);
        assert_eq!(
            out.get("members")
                .unwrap()
                .get("vibe")
                .unwrap()
                .get("adapter")
                .unwrap(),
            &Value::String("vibe".into())
        );
    }
}
