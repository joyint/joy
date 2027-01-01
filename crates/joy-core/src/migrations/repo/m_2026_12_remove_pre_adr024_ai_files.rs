// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The AI files of the earlier integration go: it synced instruction, skill and
//! capability files into `.joy/ai/` and `.joy/capabilities/`. Templates are
//! embedded and rendered into the tool directories (`.claude/`, `.qwen/`,
//! `AGENTS.md`, `.github/`); nothing reads the old files, but an AI tool
//! finding one in an old repo takes it for current. Deletes them, stages the
//! deletion, and removes `.joy/ai/` when empty. One-shot, filesystem-aware,
//! idempotent.

use std::path::Path;

use super::Reconciled;
use crate::error::JoyError;
use crate::store_fs;

const FILES: &[&str] = &[
    ".joy/ai/instructions.md",
    ".joy/ai/instructions",
    ".joy/ai/skills",
    ".joy/capabilities",
];

const TO: &str = "removed (AI templates come from the joy binary)";

/// Read-only: what this migration would remove for the project at `root`.
pub fn pending(root: &Path) -> Result<Vec<Reconciled>, JoyError> {
    Ok(FILES
        .iter()
        .filter(|rel| root.join(rel).exists())
        .map(|rel| Reconciled { key: rel, to: TO })
        .collect())
}

/// Delete the files, an emptied `.joy/ai/` with them, and stage it all.
pub fn migrate(root: &Path) -> Result<Vec<Reconciled>, JoyError> {
    let mut out = Vec::new();
    for rel in FILES {
        let path = root.join(rel);
        let removed = if path.is_dir() {
            store_fs::remove_dir_all(&path)
        } else if path.exists() {
            store_fs::remove_file(&path)
        } else {
            continue;
        };
        removed.map_err(|e| JoyError::WriteFile {
            path: path.clone(),
            source: e,
        })?;
        out.push(Reconciled { key: rel, to: TO });
    }
    if out.is_empty() {
        return Ok(out);
    }
    let ai_dir = root.join(".joy/ai");
    let ai_empty = store_fs::read_dir(&ai_dir)
        .map(|mut d| d.next().is_none())
        .unwrap_or(false);
    if ai_empty {
        let _ = store_fs::remove_dir(&ai_dir);
    }
    let staged: Vec<&str> = out.iter().map(|r| r.key).collect();
    crate::git_ops::auto_git_add(root, &staged);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_old_files_go_and_the_runtime_data_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join(".joy/ai/instructions")).unwrap();
        fs::create_dir_all(root.join(".joy/ai/skills/joy")).unwrap();
        fs::create_dir_all(root.join(".joy/capabilities")).unwrap();
        fs::write(root.join(".joy/ai/instructions.md"), "old").unwrap();
        fs::write(root.join(".joy/ai/instructions/setup.md"), "old").unwrap();
        fs::write(root.join(".joy/ai/skills/joy/SKILL.md"), "old").unwrap();
        fs::write(root.join(".joy/capabilities/plan.md"), "old").unwrap();
        fs::create_dir_all(root.join(".joy/ai/sessions")).unwrap();
        fs::write(root.join(".joy/ai/sessions/s.yaml"), "id: 1").unwrap();

        assert_eq!(pending(root).unwrap().len(), FILES.len());
        assert_eq!(migrate(root).unwrap().len(), FILES.len());
        for rel in FILES {
            assert!(!root.join(rel).exists(), "{rel}");
        }
        assert!(root.join(".joy/ai/sessions/s.yaml").is_file());
        assert!(pending(root).unwrap().is_empty());
        assert!(migrate(root).unwrap().is_empty());
    }

    #[test]
    fn an_emptied_ai_directory_goes_with_them() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join(".joy/ai/skills/joy")).unwrap();
        fs::write(root.join(".joy/ai/skills/joy/SKILL.md"), "old").unwrap();
        migrate(root).unwrap();
        assert!(!root.join(".joy/ai").exists());
        assert!(root.join(".joy").is_dir());
    }
}
