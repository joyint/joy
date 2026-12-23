// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use super::*;
use tempfile::tempdir;

fn project() -> tempfile::TempDir {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".joy/logs")).unwrap();
    dir
}

fn add(root: &Path, at: &str, target: &str) -> String {
    append(
        root,
        at,
        target,
        "item.status_changed",
        "anna@example.com",
        Some("open -> in-progress"),
    )
    .unwrap()
}

#[test]
fn a_checkout_computes_the_same_writer_name_every_time() {
    let dir = project();
    let a = writer_name(dir.path());
    assert_eq!(a, writer_name(dir.path()));
    assert!(is_writer_stem(&a), "{a}");
    assert_eq!(&a[..8], &short_hash(&branch_label(dir.path())));
}

#[test]
fn two_working_directories_are_two_writers() {
    let a = project();
    let b = project();
    assert_ne!(writer_name(a.path()), writer_name(b.path()));
}

#[test]
fn a_detached_head_writes_under_its_fixed_name() {
    let dir = project();
    let repo = git2::Repository::init(dir.path()).unwrap();
    let sig = git2::Signature::now("t", "t@x").unwrap();
    let tree = repo
        .find_tree(repo.index().unwrap().write_tree().unwrap())
        .unwrap();
    let c = repo
        .commit(Some("HEAD"), &sig, &sig, "c", &tree, &[])
        .unwrap();
    assert_ne!(branch_label(dir.path()), DETACHED);
    repo.set_head_detached(c).unwrap();
    assert_eq!(branch_label(dir.path()), DETACHED);
}

#[test]
fn one_day_one_file_appended_with_its_checksum() {
    let dir = project();
    let rel1 = add(dir.path(), "2026-12-22T08:00:00.000Z", "JOY-0001-AB");
    let rel2 = add(dir.path(), "2026-12-22T09:00:00.000Z", "JOY-0002-CD");
    assert_eq!(rel1, rel2);
    assert!(rel1.starts_with(".joy/logs/2026-12-22/"));
    let text = fs::read_to_string(dir.path().join(&rel1)).unwrap();
    // the file is YAML, and the reader of joy reads it back
    let doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
    assert_eq!(doc["events"].as_sequence().unwrap().len(), 2);
    assert_eq!(doc["checksum"]["events"].as_u64(), Some(2));
    assert_eq!(doc["checksum"]["by"].as_str(), Some("anna@example.com"));
    assert!(verify(dir.path()).unwrap().is_empty());
    // the next UTC day is another file
    let rel3 = add(dir.path(), "2026-12-23T00:00:00.000Z", "JOY-0001-AB");
    assert!(rel3.starts_with(".joy/logs/2026-12-23/"));
}

#[test]
fn details_with_quotes_newlines_and_unicode_survive() {
    let dir = project();
    let details = "a \"b\"\nc \\ d, e: f } ü";
    append(
        dir.path(),
        "2026-12-22T08:00:00.000Z",
        "v1.0.0",
        "guard.denied",
        "x",
        Some(details),
    )
    .unwrap();
    let all = days(dir.path()).unwrap();
    let lines = day_lines("2026-12-22", &all["2026-12-22"]).unwrap();
    assert_eq!(lines[0].details.as_deref(), Some(details));
    let text = fs::read_to_string(&all["2026-12-22"].writers[0]).unwrap();
    let doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
    assert_eq!(doc["events"][0]["details"].as_str(), Some(details));
}

#[test]
fn an_edited_line_fails_verify() {
    let dir = project();
    let rel = add(dir.path(), "2026-12-22T08:00:00.000Z", "JOY-0001-AB");
    let path = dir.path().join(rel);
    let text = fs::read_to_string(&path)
        .unwrap()
        .replace("JOY-0001-AB", "JOY-0009-AB");
    fs::write(&path, text).unwrap();
    let problems = verify(dir.path()).unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
}

const OLD: &str = "2026-12-20T10:00:00.000Z JOY-0001 item.created [anna@example.com]\n\
                   not a line\n\
                   2026-12-20T11:00:00.000Z JOY-0001 item.status_changed \"new -> open\" [bob@example.com]\n";

#[test]
fn old_files_are_read_beside_the_new_ones() {
    let dir = project();
    fs::write(dir.path().join(".joy/logs/2026-12-20.log"), OLD).unwrap();
    add(dir.path(), "2026-12-22T08:00:00.000Z", "JOY-0001-AB");
    let all = days(dir.path()).unwrap();
    let old = day_lines("2026-12-20", &all["2026-12-20"]).unwrap();
    assert_eq!(old.len(), 2);
    assert_eq!((old[1].w.as_str(), old[1].n), (LEGACY_WRITER, 3));
}

#[test]
fn flush_folds_closed_days_only_and_converts_old_files() {
    let dir = project();
    fs::write(dir.path().join(".joy/logs/2026-12-20.log"), OLD).unwrap();
    add(dir.path(), "2026-12-21T08:00:00.000Z", "JOY-0001-AB");
    add(dir.path(), "2026-12-22T08:00:00.000Z", "JOY-0002-AB");
    let report = flush(dir.path(), "2026-12-22").unwrap();
    assert_eq!(report.flushed.len(), 2);
    let all = days(dir.path()).unwrap();
    assert!(all["2026-12-20"].legacy.is_none());
    assert_eq!(all["2026-12-20"].flushes.len(), 1);
    assert_eq!(all["2026-12-21"].flushes.len(), 1);
    assert!(all["2026-12-21"].writers.is_empty());
    assert!(!dir.path().join(".joy/logs/2026-12-21").exists());
    assert_eq!(all["2026-12-22"].writers.len(), 1, "today stays open");
    // the second flush names the first as previous
    let second = fs::read_to_string(&all["2026-12-21"].flushes[0]).unwrap();
    let first = all["2026-12-20"].flushes[0]
        .file_stem()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert!(second.contains(&format!("file: \"{first}\"")));
    let doc: serde_yaml_ng::Value = serde_yaml_ng::from_str(&second).unwrap();
    assert_eq!(doc["events"][0]["n"].as_u64(), Some(1));
    assert!(
        verify(dir.path()).unwrap().is_empty(),
        "{:?}",
        verify(dir.path())
    );
    // nothing is lost: the same events before and after
    assert_eq!(super::super::read_all_events(dir.path()).unwrap().len(), 4);
}

#[test]
fn the_same_old_file_yields_the_same_flush_file_everywhere() {
    let a = project();
    let b = project();
    for d in [&a, &b] {
        fs::write(d.path().join(".joy/logs/2026-12-20.log"), OLD).unwrap();
        flush(d.path(), "2026-12-22").unwrap();
    }
    let name = |d: &tempfile::TempDir| days(d.path()).unwrap()["2026-12-20"].flushes[0].clone();
    assert_eq!(name(&a).file_name(), name(&b).file_name());
    assert_eq!(fs::read(name(&a)).unwrap(), fs::read(name(&b)).unwrap());
}

#[test]
fn a_late_arrival_gets_a_further_flush_file_and_readers_drop_duplicates() {
    let dir = project();
    add(dir.path(), "2026-12-21T08:00:00.000Z", "JOY-0001-AB");
    let writer = days(dir.path()).unwrap()["2026-12-21"].writers[0].clone();
    let copy = fs::read(&writer).unwrap();
    flush(dir.path(), "2026-12-22").unwrap();
    // the same writer file arrives again through a merge, plus a stranger
    fs::create_dir_all(writer.parent().unwrap()).unwrap();
    fs::write(&writer, &copy).unwrap();
    let other = writer.parent().unwrap().join("0123abcd-4567ef01.yaml");
    fs::write(&other, copy).unwrap();
    flush(dir.path(), "2026-12-22").unwrap();
    let all = days(dir.path()).unwrap();
    assert_eq!(all["2026-12-21"].flushes.len(), 2);
    let lines = day_lines("2026-12-21", &all["2026-12-21"]).unwrap();
    assert_eq!(
        lines.len(),
        2,
        "the repeated event shows once, the stranger's once"
    );
}

#[test]
fn reseal_renames_flush_files_and_keeps_links_true() {
    let dir = project();
    add(dir.path(), "2026-12-20T08:00:00.000Z", "JOY-0001-AB");
    add(dir.path(), "2026-12-21T08:00:00.000Z", "JOY-0001-AB");
    add(dir.path(), "2026-12-22T08:00:00.000Z", "JOY-0001-AB");
    flush(dir.path(), "2026-12-22").unwrap();
    // the privacy switch replaces the identity in every file
    for (_, files) in days(dir.path()).unwrap() {
        for p in files.flushes.iter().chain(files.writers.iter()) {
            let t = fs::read_to_string(p)
                .unwrap()
                .replace("anna@example.com", "m:7f3a");
            fs::write(p, t).unwrap();
        }
    }
    assert!(!verify(dir.path()).unwrap().is_empty());
    reseal(dir.path()).unwrap();
    assert!(
        verify(dir.path()).unwrap().is_empty(),
        "{:?}",
        verify(dir.path())
    );
    let all = days(dir.path()).unwrap();
    assert_eq!(all["2026-12-20"].flushes.len(), 1);
    assert_eq!(all["2026-12-21"].flushes.len(), 1);
}

#[test]
fn the_driver_takes_the_longer_side_or_unites() {
    let dir = project();
    let rel = add(dir.path(), "2026-12-22T08:00:00.000Z", "JOY-0001-AB");
    let path = dir.path().join(&rel);
    let one = fs::read_to_string(&path).unwrap();
    add(dir.path(), "2026-12-22T09:00:00.000Z", "JOY-0002-AB");
    let two = fs::read_to_string(&path).unwrap();
    assert_eq!(merge_writer_file(&one, &two), two);
    assert_eq!(merge_writer_file(&two, &one), two);
    // diverged: a line only ours, a line only theirs
    let mut theirs_lines: Vec<&str> = one.lines().collect();
    let extra = writer_line(
        "2026-12-22T08:30:00.000Z",
        "JOY-0003-AB",
        "item.created",
        "bob",
        None,
    );
    theirs_lines.push(&extra);
    let theirs = format!("{}\n", theirs_lines.join("\n"));
    let merged = merge_writer_file(&two, &theirs);
    let parts = split(&merged);
    assert_eq!(parts.events.len(), 3);
    assert!(parts.events[1].contains("JOY-0003-AB"), "sorted by time");
    fs::write(&path, &merged).unwrap();
    assert!(verify(dir.path()).unwrap().is_empty());
}

#[test]
fn paths_are_told_apart() {
    assert!(is_writer_path(
        ".joy/logs/2026-12-22/0d6e4079-a970d427.yaml"
    ));
    assert!(!is_writer_path(".joy/logs/2026-12-22-85d30db6.yaml"));
    assert!(is_flush_path(".joy/logs/2026-12-22-85d30db6.yaml"));
    assert!(!is_flush_path(".joy/logs/2026-12-22.log"));
}
