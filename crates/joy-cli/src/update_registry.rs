// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Declarative registry of joy-managed artefacts, iterated by `joy update` and
//! `joy update --check`. A new artefact is one [`UpdateItem`] impl registered
//! in [`all`].
//!
//! - [`UpdateItem::check`] is read-only and reports the state.
//! - [`UpdateItem::refresh`] writes if needed and returns whether anything
//!   changed.
//!
//! The orchestrator ([`crate::commands::update`]) groups rows by
//! [`UpdateItem::section`].

use std::path::Path;

use joy_core::init;

use crate::commands::ai;

pub use joy_core::update::{
    marker_ahead_of, CheckRow, RefreshRow, RowMark, UpdateItem, UpdateResult, SECTION_AI,
    SECTION_AUTH, SECTION_EMBEDDED, SECTION_GIT, SECTION_REPO,
};

/// Build the registry: what joy-core owns, what joy-chat-store owns, and
/// what only the CLI has (the AI tool files). Order defines section and
/// row ordering in the displayed output.
pub fn all() -> Vec<Box<dyn UpdateItem>> {
    let mut v: Vec<Box<dyn UpdateItem>> = joy_chat_store::update::project_items();
    v.push(Box::new(GitignoreBlockItem));
    for id in ai::tool_ids() {
        v.push(Box::new(AiToolItem { id }));
    }
    v
}

struct GitignoreBlockItem;

impl UpdateItem for GitignoreBlockItem {
    fn section(&self) -> &'static str {
        SECTION_GIT
    }
    fn check(&self, root: &Path) -> UpdateResult<Vec<CheckRow>> {
        let (mark, detail) = if !init::gitignore_is_current(root) {
            (RowMark::Stale, "missing or out of date")
        } else if !init::generated_instructions_are_hidden(root) {
            (RowMark::Stale, "this clone's exclude file is out of date")
        } else {
            (RowMark::Ok, "managed block present")
        };
        Ok(vec![CheckRow {
            name: ".gitignore block".into(),
            mark,
            detail: detail.into(),
        }])
    }
    fn refresh(&self, root: &Path) -> UpdateResult<Vec<RefreshRow>> {
        let before = matches!(self.check(root)?[0].mark, RowMark::Ok);
        init::ensure_gitignore(root)?;
        let after = matches!(self.check(root)?[0].mark, RowMark::Ok);
        Ok(vec![RefreshRow {
            name: ".gitignore block".into(),
            action: (!before && after).then_some("registered"),
        }])
    }
}

struct AiToolItem {
    id: &'static str,
}

impl AiToolItem {
    fn display_name(&self) -> &'static str {
        ai::tool_display_name(self.id).unwrap_or(self.id)
    }
    fn member_id(&self) -> String {
        joy_ai::naming::member_id(self.id)
    }
}

impl UpdateItem for AiToolItem {
    fn section(&self) -> &'static str {
        SECTION_AI
    }
    fn check(&self, root: &Path) -> UpdateResult<Vec<CheckRow>> {
        let installed = ai::is_tool_installed(self.id);
        let configured = ai::is_tool_configured_pub(root, self.id);
        // joy update only refreshes configured tools; "installed but
        // not configured" and "not installed" are informational, not
        // stale (the user must run joy ai init to opt in).
        let (mark, detail) = if configured {
            let stale = ai::is_tool_stale_pub(root, self.id, &self.member_id())?;
            let former = joy_core::migrations::ai_tools::pending(root, self.id);
            if !former.is_empty() {
                (
                    RowMark::Stale,
                    format!(
                        "outdated (moves to {}: {})",
                        init::SHARED_INSTRUCTIONS,
                        former.join(", ")
                    ),
                )
            } else if stale {
                (RowMark::Stale, "outdated".to_string())
            } else {
                (RowMark::Ok, "up to date".to_string())
            }
        } else if installed {
            (
                RowMark::Info,
                "installed, not configured (run joy ai init)".to_string(),
            )
        } else {
            (RowMark::Info, "not installed".to_string())
        };
        Ok(vec![CheckRow {
            name: self.display_name().to_string(),
            mark,
            detail,
        }])
    }
    fn refresh(&self, root: &Path) -> UpdateResult<Vec<RefreshRow>> {
        if !ai::is_tool_configured_pub(root, self.id) {
            // Not configured -> not joy's job to install; skip silently.
            return Ok(Vec::new());
        }
        let changed = ai::refresh_tool_by_id(root, self.id, &self.member_id())?;
        let _ = ai::sync_gitignore_for_configured_tools(root);
        Ok(vec![RefreshRow {
            name: self.display_name().to_string(),
            action: if changed { Some("refreshed") } else { None },
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_items_use_known_sections() {
        let known = [
            SECTION_REPO,
            SECTION_GIT,
            SECTION_EMBEDDED,
            SECTION_AUTH,
            SECTION_AI,
        ];
        for item in all() {
            assert!(
                known.contains(&item.section()),
                "unknown section: {}",
                item.section()
            );
        }
    }

    /// Minimal project.yaml under `root/.joy/` with the given members block.
    fn seed_project_yaml(root: &Path, members_yaml: &str) {
        let dir = root.join(".joy");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("project.yaml"),
            format!("name: Test\ncreated: 2026-01-01T00:00:00Z\n{members_yaml}"),
        )
        .unwrap();
    }

    #[test]
    fn gitignore_block_full_set_from_membership_not_local_markers() {
        // Fresh-clone shape: an AI member in project.yaml, no local marker
        // files. The expected block must still be the full fixed set, so `joy
        // update` does not strip the committed tool entries.
        let tmp = tempfile::tempdir().unwrap();
        seed_project_yaml(
            tmp.path(),
            "members:\n  \"claude\":\n    capabilities: all\n",
        );
        let entries = init::expected_gitignore_entries(tmp.path()).unwrap();
        assert_eq!(entries, init::managed_gitignore_entries());
    }

    #[test]
    fn gitignore_block_base_only_without_ai_members() {
        let tmp = tempfile::tempdir().unwrap();
        seed_project_yaml(
            tmp.path(),
            "members:\n  horst@joy:\n    capabilities: all\n",
        );
        let entries = init::expected_gitignore_entries(tmp.path()).unwrap();
        assert_eq!(entries, init::GITIGNORE_BASE_ENTRIES.to_vec());
    }

    fn rows(item: &dyn UpdateItem, root: &Path) -> (bool, String) {
        let row = item.check(root).unwrap().remove(0);
        (row.mark == RowMark::Stale, row.detail)
    }

    #[test]
    fn the_check_names_the_former_layout_and_ignore_block_before_the_update() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git2::Repository::init(root).unwrap();
        seed_project_yaml(root, "members:\n  \"qwen\":\n    capabilities: all\n");
        std::fs::create_dir_all(root.join(".qwen/skills/joy")).unwrap();
        std::fs::write(root.join(".qwen/skills/joy/SKILL.md"), "former").unwrap();
        std::fs::write(
            root.join(".qwen/QWEN.md"),
            "own\n\n<!-- joy:start -->\nformer\n<!-- joy:end -->",
        )
        .unwrap();
        let former_ignore = format!(
            "{}\n.qwen/\nAGENTS.md\n{}\n",
            init::GITIGNORE_BLOCK_START,
            init::GITIGNORE_BLOCK_END
        );
        std::fs::write(root.join(".gitignore"), &former_ignore).unwrap();

        let qwen = AiToolItem { id: "qwen" };
        let items: [&dyn UpdateItem; 2] = [&GitignoreBlockItem, &qwen];
        assert!(rows(items[0], root).0);
        assert_eq!(
            rows(items[1], root),
            (
                true,
                "outdated (moves to AGENTS.md: .qwen/QWEN.md, .qwen/skills/joy)".into()
            )
        );
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            former_ignore
        );

        for item in items {
            assert!(item.refresh(root).unwrap()[0].action.is_some());
        }
        for item in items {
            assert!(!rows(item, root).0);
            assert!(item.refresh(root).unwrap()[0].action.is_none());
        }
        assert_eq!(
            std::fs::read_to_string(root.join(".qwen/QWEN.md")).unwrap(),
            "own\n"
        );
    }
}
