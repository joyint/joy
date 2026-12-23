// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! 2026-12: the CI merge file joy used to write goes (JOY-02FE-67).
//!
//! joy wrote one file per forge, each nothing but a block between
//! `# joy:start -- managed by joy` and `# joy:end`. A file that is
//! exactly such a block is removed. A file with more in it, or a GitLab
//! file that `.gitlab-ci.yml` still includes, is left where it is and
//! named with what to do, because removing it would take something of
//! the person's with it or break their pipeline.
//!
//! One-shot, filesystem-aware, idempotent. Remove this module and its
//! entries in `repo::apply` / `repo::pending` after the deprecation
//! window.

use std::path::Path;

use super::Reconciled;
use crate::error::JoyError;

const START: &str = "# joy:start -- managed by joy";
const END: &str = "# joy:end";

const GITHUB: &str = ".github/workflows/joy-merge.yml";
const GITEA: &str = ".gitea/workflows/joy-merge.yml";
const GITLAB: &str = ".joy/ci/gitlab.yml";
const GITLAB_CI: &str = ".gitlab-ci.yml";

const REMOVED: &str = "removed (joy no longer ships a CI merge job)";
const EDITED: &str =
    "left in place: it holds more than joy's block; delete it, or drop its joy:start and joy:end lines to keep it";
const INCLUDED: &str =
    "left in place: .gitlab-ci.yml includes it; remove that include, then this file";

/// What to do with one file joy may have written.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Absent,
    Remove,
    Keep(&'static str),
}

/// Whether `text` is nothing but joy's managed block.
fn only_joys_block(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let framed = matches!(
        (lines.first(), lines.last()),
        (Some(first), Some(last)) if first.starts_with(START) && last.trim() == END
    );
    framed && lines.iter().filter(|l| l.starts_with(START)).count() == 1
}

fn verdict(root: &Path, rel: &str) -> Verdict {
    let Ok(text) = std::fs::read_to_string(root.join(rel)) else {
        return Verdict::Absent;
    };
    if !text.contains(START) {
        // a file of the person's own with the same name
        return Verdict::Absent;
    }
    if !only_joys_block(&text) {
        return Verdict::Keep(EDITED);
    }
    if rel == GITLAB {
        let included = std::fs::read_to_string(root.join(GITLAB_CI))
            .map(|ci| ci.contains(GITLAB))
            .unwrap_or(false);
        if included {
            return Verdict::Keep(INCLUDED);
        }
    }
    Verdict::Remove
}

/// Read-only: what this migration would do at `root`.
pub fn pending(root: &Path) -> Result<Vec<Reconciled>, JoyError> {
    Ok([GITHUB, GITEA, GITLAB]
        .into_iter()
        .filter_map(|rel| match verdict(root, rel) {
            Verdict::Absent => None,
            Verdict::Remove => Some(Reconciled {
                key: rel,
                to: REMOVED,
            }),
            Verdict::Keep(why) => Some(Reconciled { key: rel, to: why }),
        })
        .collect())
}

/// Remove every file that is nothing but joy's block; name the others.
pub fn migrate(root: &Path) -> Result<Vec<Reconciled>, JoyError> {
    let mut out = Vec::new();
    for rel in [GITHUB, GITEA, GITLAB] {
        match verdict(root, rel) {
            Verdict::Absent => {}
            Verdict::Keep(why) => out.push(Reconciled { key: rel, to: why }),
            Verdict::Remove => {
                let path = root.join(rel);
                std::fs::remove_file(&path).map_err(|e| JoyError::WriteFile {
                    path: path.clone(),
                    source: e,
                })?;
                if let Some(parent) = path.parent() {
                    // the directory joy made for it, when nothing else is in it
                    let _ = std::fs::remove_dir(parent);
                }
                crate::git_ops::auto_git_add(root, &[rel]);
                out.push(Reconciled {
                    key: rel,
                    to: REMOVED,
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    const BLOCK: &str = "# joy:start -- managed by joy, do not edit manually (JOY-02AC-53)\n\
                         name: Joy merge\non: pull_request\n# joy:end\n";

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_file_that_is_only_joys_block_is_removed() {
        let dir = tempdir().unwrap();
        write(dir.path(), GITHUB, BLOCK);
        write(dir.path(), GITEA, BLOCK);
        assert_eq!(pending(dir.path()).unwrap().len(), 2);
        assert!(dir.path().join(GITHUB).exists(), "pending removes nothing");

        let done = migrate(dir.path()).unwrap();
        assert_eq!(done.len(), 2);
        assert!(done.iter().all(|r| r.to == REMOVED));
        assert!(!dir.path().join(GITHUB).exists());
        assert!(!dir.path().join(GITEA).exists());
        assert!(pending(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn a_workflow_directory_with_other_files_stays() {
        let dir = tempdir().unwrap();
        write(dir.path(), GITHUB, BLOCK);
        write(dir.path(), ".github/workflows/ci.yml", "name: ci\n");
        migrate(dir.path()).unwrap();
        assert!(dir.path().join(".github/workflows/ci.yml").is_file());
    }

    #[test]
    fn a_file_with_more_than_joys_block_is_left_and_named() {
        let dir = tempdir().unwrap();
        let edited = format!("{BLOCK}\njobs-of-mine:\n  runs-on: ubuntu-latest\n");
        write(dir.path(), GITHUB, &edited);
        let done = migrate(dir.path()).unwrap();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].to, EDITED);
        assert_eq!(fs::read_to_string(dir.path().join(GITHUB)).unwrap(), edited);
    }

    #[test]
    fn a_file_of_the_persons_own_with_that_name_is_not_joys() {
        let dir = tempdir().unwrap();
        write(dir.path(), GITHUB, "name: mine\n");
        assert!(pending(dir.path()).unwrap().is_empty());
        assert!(migrate(dir.path()).unwrap().is_empty());
        assert!(dir.path().join(GITHUB).is_file());
    }

    #[test]
    fn a_gitlab_file_still_included_stays_until_the_include_goes() {
        let dir = tempdir().unwrap();
        write(dir.path(), GITLAB, BLOCK);
        write(
            dir.path(),
            GITLAB_CI,
            "include:\n  - local: .joy/ci/gitlab.yml\n",
        );
        let done = migrate(dir.path()).unwrap();
        assert_eq!(done[0].to, INCLUDED);
        assert!(dir.path().join(GITLAB).is_file());

        write(dir.path(), GITLAB_CI, "stages: [test]\n");
        let done = migrate(dir.path()).unwrap();
        assert_eq!(done[0].to, REMOVED);
        assert!(!dir.path().join(GITLAB).exists());
    }

    #[test]
    fn nothing_to_do_without_the_files() {
        let dir = tempdir().unwrap();
        assert!(pending(dir.path()).unwrap().is_empty());
        assert!(migrate(dir.path()).unwrap().is_empty());
    }
}
