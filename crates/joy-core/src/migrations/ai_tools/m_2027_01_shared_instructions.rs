// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! All tools share `AGENTS.md` and `.agents/skills/joy/`. Each tool's own copy
//! goes: the joy block in `.qwen/QWEN.md` and `.github/copilot-instructions.md`,
//! the skill in `.qwen`, `.vibe` and `.github`, the prompt file, and the
//! `allowTools` entries of the Copilot settings, a key Copilot does not read.
//! Filesystem-aware, idempotent.

use std::path::Path;

use crate::error::JoyError;
use crate::init::SHARED_INSTRUCTIONS;
use crate::managed_block::INSTRUCTIONS;
use crate::store_fs;

const COPILOT_INSTRUCTIONS: &str = ".github/copilot-instructions.md";
const COPILOT_SETTINGS: &str = ".github/copilot/settings.json";
const COPILOT_PROMPT: &str = ".github/prompts/joy.prompt.md";
const COPILOT_ALLOW_KEY: &str = "allowTools";
const COPILOT_ALLOWED: &[&str] = &["shell(joy:*)", "shell(jyn:*)"];

/// What the tools read now.
const IN_USE: &[&str] = &[
    SHARED_INSTRUCTIONS,
    ".claude/CLAUDE.md",
    ".agents/skills/joy",
    ".claude/skills/joy",
];

pub const INSTRUCTION_FILES: &[&str] = &[COPILOT_INSTRUCTIONS];

pub const LEFTOVERS: &[(&str, &str)] = &[
    (COPILOT_SETTINGS, "GitHub Copilot"),
    (".github/skills/joy/", "GitHub Copilot"),
    (COPILOT_PROMPT, "GitHub Copilot"),
];

pub const RETIRED_ENTRIES: &[&str] = &[
    "AGENTS.md",
    COPILOT_INSTRUCTIONS,
    ".github/copilot/",
    ".github/skills/",
    ".github/prompts/",
];

fn instructions(tool: &str) -> Option<&'static str> {
    match tool {
        "qwen" => Some(".qwen/QWEN.md"),
        "copilot" => Some(COPILOT_INSTRUCTIONS),
        _ => None,
    }
}

fn skill(tool: &str) -> Option<&'static str> {
    match tool {
        "qwen" => Some(".qwen/skills/joy"),
        "vibe" => Some(".vibe/skills/joy"),
        "copilot" => Some(".github/skills/joy"),
        _ => None,
    }
}

pub fn was_configured(root: &Path, tool: &str) -> bool {
    skill(tool).is_some_and(|dir| root.join(dir).join("SKILL.md").is_file())
}

/// Whether `rel` leads to a place the tools read now.
fn in_use(root: &Path, rel: &str) -> bool {
    let real = |rel: &str| std::fs::canonicalize(root.join(rel)).ok();
    real(rel).is_some_and(|at| IN_USE.iter().any(|used| real(used).as_ref() == Some(&at)))
}

pub fn pending(root: &Path, tool: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    if let Some(rel) = instructions(tool).filter(|rel| !in_use(root, rel)) {
        if store_fs::read_to_string(root.join(rel))
            .is_ok_and(|text| INSTRUCTIONS.body(&text).is_some())
        {
            out.push(rel);
        }
    }
    out.extend(skill(tool).filter(|dir| root.join(dir).is_dir() && !in_use(root, dir)));
    if tool == "copilot" {
        if root.join(COPILOT_PROMPT).is_file() {
            out.push(COPILOT_PROMPT);
        }
        if without_allowed(root).is_some() {
            out.push(COPILOT_SETTINGS);
        }
    }
    out
}

pub fn migrate(root: &Path, tool: &str) -> Result<bool, JoyError> {
    let pending = pending(root, tool);
    for rel in &pending {
        let path = root.join(rel);
        let done = if instructions(tool) == Some(rel) {
            let own = INSTRUCTIONS.take_out(&store_fs::read_to_string(&path)?);
            if own.trim().is_empty() {
                store_fs::remove_file(&path)
            } else {
                store_fs::write(&path, own)
            }
        } else if *rel == COPILOT_SETTINGS {
            match without_allowed(root) {
                Some(rest) if rest.as_object().is_some_and(|map| !map.is_empty()) => {
                    store_fs::write(&path, format!("{}\n", serde_json::to_string_pretty(&rest)?))
                }
                _ => store_fs::remove_file(&path),
            }
        } else if path.is_dir() {
            store_fs::remove_dir_all(&path)
        } else {
            store_fs::remove_file(&path)
        };
        done.map_err(|e| JoyError::WriteFile {
            path: path.clone(),
            source: e,
        })?;
        remove_empty_parents(root, &path);
    }
    Ok(!pending.is_empty())
}

/// The Copilot settings without joy's entries; `None` when they hold none.
fn without_allowed(root: &Path) -> Option<serde_json::Value> {
    let text = store_fs::read_to_string(root.join(COPILOT_SETTINGS)).ok()?;
    let mut settings: serde_json::Value = serde_json::from_str(&text).ok()?;
    let allowed = settings.get_mut(COPILOT_ALLOW_KEY)?.as_array_mut()?;
    let before = allowed.len();
    allowed.retain(|v| !v.as_str().is_some_and(|s| COPILOT_ALLOWED.contains(&s)));
    if allowed.len() == before {
        return None;
    }
    if allowed.is_empty() {
        settings.as_object_mut()?.remove(COPILOT_ALLOW_KEY);
    }
    Some(settings)
}

fn remove_empty_parents(root: &Path, path: &Path) {
    let mut dir = path.parent();
    while let Some(here) = dir.filter(|d| *d != root && d.starts_with(root)) {
        if store_fs::remove_dir(here).is_err() {
            return;
        }
        dir = here.parent();
    }
}
