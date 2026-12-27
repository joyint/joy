// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! 2026-12: `updated` and `updated_by` leave the item files (JOY-02FF-73).
//!
//! joy derives both from the event log when it loads an item. An item
//! file of joy before holds them; where its `updated` is newer than the
//! newest event the log has about the item (a change made before the log
//! named it), that value would be lost, so it becomes one `item.updated`
//! event first: one flush file per UTC day of such values, written from
//! the files' content alone, so two lines of development that run this
//! migration write the same bytes and merge without a conflict. Then the
//! two fields go out of every plaintext item and job file. An encrypted
//! file is left for its next save, which writes it without them.
//!
//! The project's `format` is lifted first (`store::FORMAT_ITEM_UPDATED`),
//! so an older joy names the update it needs instead of stopping on
//! "missing field `updated`". joy 0.25.0 to 0.25.5 took the fields out
//! without it; a project from them gets the number here too.
//!
//! A project that still waits for the person's update (member files,
//! JOY-02CC-C1) is left as it is: that update is where the person agrees
//! that everyone needs a newer joy, and nothing changes what an older
//! joy reads before it.
//!
//! One-shot, filesystem-aware, idempotent. Remove this module and its
//! entries in `repo::apply` / `repo::pending` after the deprecation
//! window.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::Reconciled;
use crate::error::JoyError;
use crate::store;

const KEY: &str = "items: updated, updated_by";
const MOVED: &str = "read from the log from now on";
const FORMAT: Reconciled = Reconciled {
    key: "project.yaml: format",
    to: "6, everyone needs joy 0.25 or newer",
};

/// Whether the project has item files and says less than they need.
fn format_behind(root: &Path) -> bool {
    crate::migrations::waiting(root).is_none()
        && store::item_format_missing(root)
        && [store::ITEMS_DIR, store::JOBS_DIR].iter().any(|sub| {
            std::fs::read_dir(store::joy_dir(root).join(sub)).is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|e| e.path().extension().is_some_and(|x| x == "yaml"))
            })
        })
}

/// The plaintext item and job files that still hold either field.
fn holding(root: &Path) -> Vec<(PathBuf, serde_yaml_ng::Value)> {
    let mut out = Vec::new();
    if crate::migrations::waiting(root).is_some() {
        return out;
    }
    for sub in [store::ITEMS_DIR, store::JOBS_DIR] {
        let dir = store::joy_dir(root).join(sub);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "yaml"))
            .collect();
        paths.sort();
        for path in paths {
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if crate::merge::is_joycrypt_blob(&bytes) {
                continue;
            }
            let Ok(value) = serde_yaml_ng::from_slice::<serde_yaml_ng::Value>(&bytes) else {
                continue;
            };
            let holds = value
                .as_mapping()
                .is_some_and(|m| m.contains_key("updated") || m.contains_key("updated_by"));
            if holds {
                out.push((path, value));
            }
        }
    }
    out
}

/// Read-only: whether any item file still holds the fields, and whether
/// the project says the format its item files need.
pub fn pending(root: &Path) -> Result<Vec<Reconciled>, JoyError> {
    let mut out = Vec::new();
    if format_behind(root) {
        out.push(FORMAT);
    }
    if !holding(root).is_empty() {
        out.push(Reconciled {
            key: KEY,
            to: MOVED,
        });
    }
    Ok(out)
}

fn text(v: &serde_yaml_ng::Value, key: &str) -> Option<String> {
    match v.get(key)? {
        serde_yaml_ng::Value::String(s) => Some(s.clone()),
        other => serde_yaml_ng::to_string(other)
            .ok()
            .map(|s| s.trim().to_string()),
    }
}

/// Keep what the log does not know, then take the fields out.
pub fn migrate(root: &Path) -> Result<Vec<Reconciled>, JoyError> {
    let mut out = Vec::new();
    if format_behind(root) {
        store::raise_format(root, store::FORMAT_ITEM_UPDATED)?;
        out.push(FORMAT);
    }
    let files = holding(root);
    if files.is_empty() {
        return Ok(out);
    }
    let last = crate::event_log::last_change_by_target(root)?;
    // day -> (at, id, event, by)
    let mut keep: BTreeMap<String, Vec<(String, String, String, String)>> = BTreeMap::new();
    for (_, value) in &files {
        let (Some(id), Some(updated)) = (text(value, "id"), text(value, "updated")) else {
            continue;
        };
        let Ok(at) = updated.parse::<chrono::DateTime<chrono::Utc>>() else {
            continue;
        };
        let at = at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let short = id.rsplit_once('-').map(|(s, _)| s.to_string());
        let newest = [Some(id.clone()), short]
            .into_iter()
            .flatten()
            .filter_map(|n| last.get(&n).map(|(a, _)| a.clone()))
            .max();
        if newest.is_some_and(|n| n >= at) {
            continue;
        }
        let by = text(value, "updated_by")
            .or_else(|| text(value, "created_by"))
            .unwrap_or_default();
        keep.entry(at[..10].to_string()).or_default().push((
            at,
            id,
            "item.updated".to_string(),
            by,
        ));
    }
    for (day, mut events) in keep {
        events.sort();
        crate::event_log::files::write_synthetic_flush(
            root,
            &day,
            crate::event_log::files::MIGRATION_WRITER,
            &events,
        )?;
    }
    for (path, value) in files {
        let text = crate::items::item_file_text(value)?;
        std::fs::write(&path, text).map_err(|e| JoyError::WriteFile {
            path: path.clone(),
            source: e,
        })?;
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        crate::git_ops::auto_git_add(root, &[&rel]);
    }
    out.push(Reconciled {
        key: KEY,
        to: MOVED,
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn item(root: &Path, id: &str, updated: &str) {
        let dir = root.join(".joy/items");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("{id}-x.yaml")),
            format!(
                "id: {id}\ntitle: x\ntype: task\nstatus: new\npriority: medium\n\
                 created: 2026-01-01T00:00:00Z\nupdated: {updated}\nupdated_by: f@x\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn a_newer_updated_becomes_an_event_and_the_fields_leave_the_file() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".joy/logs")).unwrap();
        item(dir.path(), "T-0001-AB", "2026-06-01T09:30:00Z");
        item(dir.path(), "T-0002-CD", "2026-02-01T00:00:00Z");
        fs::write(
            dir.path().join(".joy/logs/2026-03-01.log"),
            "2026-03-01T10:00:00.000Z T-0002 item.status_changed [old@x]\n\
             2026-03-01T10:00:00.000Z T-0001-AB item.created [old@x]\n",
        )
        .unwrap();
        let before: Vec<_> = crate::items::load_items(dir.path())
            .unwrap()
            .into_iter()
            .map(|i| (i.id, i.updated, i.updated_by))
            .collect();
        assert_eq!(pending(dir.path()).unwrap().len(), 1);
        migrate(dir.path()).unwrap();
        assert!(pending(dir.path()).unwrap().is_empty());
        for entry in fs::read_dir(dir.path().join(".joy/items")).unwrap() {
            let t = fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(!t.contains("updated"), "{t}");
        }
        // nothing is lost: the derived values are the ones the files held
        // or the log's newer ones
        let after: Vec<_> = crate::items::load_items(dir.path())
            .unwrap()
            .into_iter()
            .map(|i| (i.id, i.updated, i.updated_by))
            .collect();
        assert_eq!(before, after);
        // one event for T-0001-AB only; T-0002's log line is newer
        let days = crate::event_log::files::days(dir.path()).unwrap();
        assert_eq!(days["2026-06-01"].flushes.len(), 1);
        assert!(crate::event_log::files::verify(dir.path())
            .unwrap()
            .is_empty());
        // a second run finds nothing to do
        assert!(migrate(dir.path()).unwrap().is_empty());
    }

    /// An older joy meets the number before it meets a file it cannot
    /// read, also in a project joy 0.25.0 to 0.25.5 converted without it.
    #[test]
    fn the_project_says_the_format_its_items_need() {
        for updated in ["updated: 2026-06-01T09:30:00Z\n", ""] {
            let dir = tempdir().unwrap();
            let root = dir.path();
            fs::create_dir_all(root.join(".joy/items")).unwrap();
            let project = root.join(".joy/project.yaml");
            let before =
                "format: 4\nname: T\nacronym: T\ncreated: 2026-01-01T00:00:00Z\nmembers: []\n";
            fs::write(&project, before).unwrap();
            // no item yet: nothing an older joy could not read
            assert!(migrate(root).unwrap().is_empty());
            assert_eq!(fs::read_to_string(&project).unwrap(), before);
            fs::write(
                root.join(".joy/items/T-0001-AB-x.yaml"),
                format!(
                    "id: T-0001-AB\ntitle: x\ntype: task\nstatus: new\npriority: medium\n\
                     created: 2026-01-01T00:00:00Z\n{updated}"
                ),
            )
            .unwrap();
            assert!(!pending(root).unwrap().is_empty());
            migrate(root).unwrap();
            let text = fs::read_to_string(&project).unwrap();
            assert!(text.starts_with("format: 6\n"), "{text}");
            assert!(pending(root).unwrap().is_empty());
            assert!(migrate(root).unwrap().is_empty());
        }
    }

    #[test]
    fn two_lines_write_the_same_bytes() {
        let a = tempdir().unwrap();
        let b = tempdir().unwrap();
        for d in [&a, &b] {
            fs::create_dir_all(d.path().join(".joy/logs")).unwrap();
            item(d.path(), "T-0001-AB", "2026-06-01T09:30:00Z");
            migrate(d.path()).unwrap();
        }
        let file = |d: &tempfile::TempDir| {
            crate::event_log::files::days(d.path()).unwrap()["2026-06-01"].flushes[0].clone()
        };
        assert_eq!(file(&a).file_name(), file(&b).file_name());
        assert_eq!(fs::read(file(&a)).unwrap(), fs::read(file(&b)).unwrap());
    }
}
