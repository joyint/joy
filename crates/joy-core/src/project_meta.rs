// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The get/set core of `joy project`: the key catalogue, the read snapshot and
//! the per-key write rules for project metadata.
//!
//! Shared by the CLI, the desktop app and the platform server, so all apply the
//! same validation and normalization. The CLI keeps clap parsing, editor flows,
//! printing and JSON payload shapes.

use std::path::Path;

use anyhow::{bail, Result};

use crate::model::project::{validate_acronym, PrivacyMode};
use crate::model::Project;
use crate::plugins::remote::Asking;

/// The keys `joy project get`/`set` know, in display order. Also the
/// completion source for the CLI's key argument.
pub const PROJECT_KEYS: &[&str] = &[
    "name",
    "acronym",
    "description",
    "language",
    "forge",
    "privacy",
    "created",
    "docs.architecture",
    "docs.vision",
    "docs.contributing",
    "release.version-files",
];

/// Keys whose value is a list. They accept `--add` / `--rm` on `joy project
/// set` plus CSV for whole-list replacement; `get` prints one entry per line (a
/// JSON array under --json). Scalar keys reject `--add`/`--rm`.
pub const LIST_KEYS: &[&str] = &["release.version-files"];

pub fn is_list_key(key: &str) -> bool {
    LIST_KEYS.contains(&key)
}

/// Strip a trailing `.*` (or bare `*`) from `key` and return the
/// prefix that remains. `None` when the key has no wildcard.
pub fn wildcard_prefix(key: &str) -> Option<&str> {
    if key == "*" {
        Some("")
    } else {
        key.strip_suffix(".*")
    }
}

/// Read-exposed metadata as a nested JSON tree shaped like PROJECT_KEYS, with a
/// `docs` object of the three resolved doc paths. Unset optional fields
/// (acronym, description) are `null`.
pub fn project_value_tree(root: &std::path::Path, project: &Project) -> serde_json::Value {
    let version_files: serde_json::Value = match crate::version_files::version_files_get(root) {
        Ok(v) if !v.is_empty() => {
            serde_json::Value::Array(v.into_iter().map(serde_json::Value::String).collect())
        }
        _ => serde_json::Value::Null,
    };
    serde_json::json!({
        "name": project.name,
        "acronym": project.acronym,
        "description": project.description,
        "language": project.language,
        "forge": project.forge,
        "privacy": project.privacy().map(|p| p.to_string()).unwrap_or_else(|| "none".to_string()),
        "created": project.created.format("%Y-%m-%d %H:%M").to_string(),
        "docs": {
            "architecture": project.docs.architecture_or_default(),
            "vision": project.docs.vision_or_default(),
            "contributing": project.docs.contributing_or_default(),
        },
        "release": {
            "version-files": version_files,
        }
    })
}

/// Apply one scalar `joy project set` write to the in-memory project, with the
/// per-key validation and normalization. The caller persists and prunes
/// afterwards.
pub fn set_value(project: &mut Project, key: &str, value: &str) -> Result<()> {
    set(project, key, value, &Asking::rootless())
}

/// [`set_value`] for a checkout, whose own plugins count for `forge` too.
pub fn set_value_in(root: &Path, project: &mut Project, key: &str, value: &str) -> Result<()> {
    set(project, key, value, &Asking::in_project(root))
}

fn set(project: &mut Project, key: &str, value: &str, asking: &Asking) -> Result<()> {
    match key {
        "name" => project.name = value.to_string(),
        "description" => {
            project.description = if value.is_empty() || value == "none" {
                None
            } else {
                Some(value.to_string())
            };
        }
        "language" => {
            // Two letters.
            project.language =
                crate::model::project::validate_language(value).map_err(|e| anyhow::anyhow!(e))?;
        }
        "forge" => project.forge = normalize_forge_value(value, asking)?,
        "privacy" => match value.trim() {
            "none" => project.set_privacy_non_anonymous(None)?,
            "open" => project.set_privacy_non_anonymous(Some(PrivacyMode::Open))?,
            "anonymous" => anyhow::bail!(
                "privacy: anonymous is not yet implemented; it arrives with the mode transition"
            ),
            other => {
                anyhow::bail!("invalid privacy mode '{other}'; expected: none, open, or anonymous")
            }
        },
        "docs.architecture" => project.docs.architecture = normalize_docs_value(value),
        "docs.vision" => project.docs.vision = normalize_docs_value(value),
        "docs.contributing" => project.docs.contributing = normalize_docs_value(value),
        "acronym" => {
            let normalized = validate_acronym(value).map_err(|e| anyhow::anyhow!(e))?;
            project.acronym = Some(normalized);
        }
        "created" => {
            anyhow::bail!("'created' is read-only");
        }
        _ => anyhow::bail!(
            "unknown key: {key}\nknown keys: {}",
            PROJECT_KEYS.join(", ")
        ),
    }
    Ok(())
}

/// Normalize a `forge:` value. Empty clears the field (auto-detection at
/// publish time). `"none"` is an explicit opt-out, stored verbatim. Anything
/// else must name a plugin for remotes; read-time stays lenient.
fn normalize_forge_value(value: &str, asking: &Asking) -> Result<Option<String>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed == "none" {
        return Ok(Some("none".to_string()));
    }
    let plugins = crate::plugins::remote::all(asking);
    if plugins.iter().any(|plugin| plugin.id() == trimmed) {
        return Ok(Some(trimmed.to_string()));
    }
    if let Some(plugin) = crate::plugins::remote::refused_by_id(trimmed, asking) {
        return Err(crate::plugins::Error::refused(plugin.display(), plugin.id()).into());
    }
    bail!(
        "unsupported forge '{trimmed}'\n  = help: supported values are: {}, none (pass an empty value to clear)",
        plugins
            .iter()
            .map(|plugin| plugin.id())
            .collect::<Vec<_>>()
            .join(", ")
    );
}

/// Empty / "none" / "default" reset a docs path to its built-in default.
pub fn normalize_docs_value(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("default")
    {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Read the current scalar value for `key` as plain text. Empty string for
/// unset Option fields and for `docs.*` overrides at the built-in default.
pub fn current_scalar_value(project: &Project, key: &str) -> String {
    match key {
        "name" => project.name.clone(),
        "acronym" => project.acronym.clone().unwrap_or_default(),
        "description" => project.description.clone().unwrap_or_default(),
        "language" => project.language.clone(),
        "forge" => project.forge.clone().unwrap_or_default(),
        "privacy" => project
            .privacy()
            .map(|p| p.to_string())
            .unwrap_or_else(|| "none".to_string()),
        "docs.architecture" => project.docs.architecture.clone().unwrap_or_default(),
        "docs.vision" => project.docs.vision.clone().unwrap_or_default(),
        "docs.contributing" => project.docs.contributing.clone().unwrap_or_default(),
        _ => String::new(),
    }
}

/// For `Option<String>` project fields (acronym, description): unset is `null`,
/// not the string `"null"`.
pub fn value_as_optional_string(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// Render a JSON leaf for terminal display: strings verbatim (no
/// quotes), null as the empty string, everything else via Display.
pub fn scalar_str(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_is_two_letters_when_set() {
        let mut project = Project::new("Test".into(), Some("TP".into()));
        set_value(&mut project, "language", " DE ").unwrap();
        assert_eq!(project.language, "de");
        let refused = set_value(&mut project, "language", "german").unwrap_err();
        assert!(refused.to_string().contains("two letters"), "{refused}");
        assert_eq!(project.language, "de", "a refused value changes nothing");
    }
}
