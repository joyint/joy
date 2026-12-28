// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Pattern-based version bumping across configured files.
//!
//! Each file listed in `release.version-files` is processed with a
//! simple text substitution: every quoted occurrence of the current
//! version (`"X.Y.Z"`) is replaced by the new one. This captures both
//! the primary package version and any internal dependency pins that
//! use the same version string, without parsing the file as
//! TOML/JSON/YAML. The one exception is a `Cargo.toml`: a dependency
//! without a `path` is somebody else's crate, and its requirement stays
//! as it is even when it carries the same number (JOY-031A-06).
//!
//! Lockfiles, changelogs, and other derived state are not joy's
//! concern -- the project orchestrates those between `joy release
//! bump` and `joy release record` in its own release script.
//!
//! Lives in joy-core (moved from joy-cli) so the desktop app and the
//! platform server, which link joy-core as a library, run the exact
//! same bump logic as the CLI instead of re-implementing it.

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

/// A version file entry from project.yaml. Only the path is needed;
/// the replacement is purely textual.
#[derive(Debug, Clone)]
pub struct VersionFile {
    pub path: String,
}

/// Result of a single file bump.
#[derive(Debug)]
pub struct BumpResult {
    pub path: PathBuf,
    pub replacements: usize,
}

/// Bump versions in all configured files. Returns one result per
/// matched file. Files with zero replacements are still returned so
/// the caller can warn about stale configuration.
pub fn bump_all(
    root: &Path,
    files: &[VersionFile],
    old_version: &str,
    new_version: &str,
) -> Result<Vec<BumpResult>> {
    let mut results = Vec::new();

    for file in files {
        let paths = expand_glob(root, &file.path)?;
        if paths.is_empty() {
            bail!(
                "no files matching '{}'\n  = help: check release.version-files in project.yaml",
                file.path
            );
        }
        for path in paths {
            results.push(bump_file(&path, old_version, new_version)?);
        }
    }

    Ok(results)
}

/// The files one `release.version-files` entry names, which may be a
/// glob. Public because the commit that records a release has to stage
/// exactly the files the bump patched and nothing else, and that
/// is this list.
pub fn expand(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    expand_glob(root, pattern)
}

fn expand_glob(root: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    // The pattern comes from the committed project.yaml, so it is
    // repository content, not the member's word: it names files of
    // this project and nothing above or beside it.
    let relative = Path::new(pattern);
    if relative.is_absolute()
        || relative.components().any(|c| {
            !matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
    {
        anyhow::bail!("version file pattern leaves the project: {pattern}");
    }
    let full_pattern = root.join(pattern).to_string_lossy().to_string();
    let real_root = root
        .canonicalize()
        .with_context(|| format!("failed to resolve {}", root.display()))?;
    let mut paths = Vec::new();
    for path in glob::glob(&full_pattern)
        .with_context(|| format!("invalid glob pattern: {pattern}"))?
        .filter_map(|r| r.ok())
    {
        // A symlink inside the project may still point out of it.
        let real = path
            .canonicalize()
            .with_context(|| format!("failed to resolve {}", path.display()))?;
        if !real.starts_with(&real_root) {
            anyhow::bail!("version file leaves the project: {}", path.display());
        }
        paths.push(path);
    }
    Ok(paths)
}

/// Replace every quoted occurrence of `old_version` with `new_version`
/// in the file. Matches `"X.Y.Z"` (double quotes) and `'X.Y.Z'`
/// (single quotes) so TOML, JSON, and YAML string literals all land.
/// Unquoted occurrences (comments, plain YAML scalars) are left alone
/// to avoid catching unrelated mentions of the version string, and so
/// are the requirements on foreign crates in a `Cargo.toml`.
pub fn bump_file(path: &Path, old_version: &str, new_version: &str) -> Result<BumpResult> {
    let content =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;

    let foreign = if path.file_name().is_some_and(|name| name == "Cargo.toml") {
        foreign_requirements(&content)
    } else {
        Vec::new()
    };

    let mut updated = String::with_capacity(content.len());
    let mut replacements = 0usize;
    let mut done = 0usize;
    for range in foreign {
        replacements += push_bumped(
            &mut updated,
            &content[done..range.start],
            old_version,
            new_version,
        );
        updated.push_str(&content[range.clone()]);
        done = range.end;
    }
    replacements += push_bumped(&mut updated, &content[done..], old_version, new_version);

    if updated != content {
        fs::write(path, updated).with_context(|| format!("failed to write {}", path.display()))?;
    }

    Ok(BumpResult {
        path: path.to_path_buf(),
        replacements,
    })
}

/// Append `part` to `out` with every quoted `old` replaced by `new`;
/// returns how many there were.
fn push_bumped(out: &mut String, part: &str, old: &str, new: &str) -> usize {
    let mut part = part.to_string();
    let mut replacements = 0;
    for quote in ['"', '\''] {
        let needle = format!("{quote}{old}{quote}");
        replacements += part.matches(&needle).count();
        part = part.replace(&needle, &format!("{quote}{new}{quote}"));
    }
    out.push_str(&part);
    replacements
}

/// The dependency entries of a `Cargo.toml` that name no `path`, as byte
/// ranges in ascending order: `name = "1.0"`, `name = { version = "1.0" }`
/// over one or more lines, and a whole `[dependencies.name]` table.
fn foreign_requirements(content: &str) -> Vec<Range<usize>> {
    enum Table {
        /// Not about dependencies.
        Other,
        /// `[dependencies]` and its kind: one entry after the other.
        Entries,
        /// `[dependencies.name]`: the table is the entry.
        Entry { start: usize, own: bool },
    }
    let mut foreign = Vec::new();
    let mut table = Table::Other;
    // The entry that is still open over several lines: its start, how deep
    // its brackets stand, and whether it named a path so far.
    let mut open: Option<(usize, i32, bool)> = None;
    let mut at = 0usize;
    for line in content.split_inclusive('\n') {
        let (start, end) = (at, at + line.len());
        at = end;
        let bare = without_strings_and_comment(line);
        let depth =
            bare.matches(['{', '[']).count() as i32 - bare.matches(['}', ']']).count() as i32;

        if let Some((entry, level, own)) = open.take() {
            let (level, own) = (level + depth, own || names_a_path(&bare));
            if level > 0 {
                open = Some((entry, level, own));
            } else if !own {
                foreign.push(entry..end);
            }
            continue;
        }
        if bare.trim_start().starts_with('[') {
            if let Table::Entry { start: entry, own } = table {
                if !own {
                    foreign.push(entry..start);
                }
            }
            let segments = header_segments(line);
            let is_dependencies = |segment: Option<&String>| {
                segment.is_some_and(|s| {
                    matches!(
                        s.as_str(),
                        "dependencies" | "dev-dependencies" | "build-dependencies"
                    )
                })
            };
            table = if is_dependencies(segments.last()) {
                Table::Entries
            } else if is_dependencies(segments.iter().rev().nth(1)) {
                Table::Entry {
                    start: end,
                    own: false,
                }
            } else {
                Table::Other
            };
            continue;
        }
        match &mut table {
            Table::Other => {}
            Table::Entry { own, .. } => *own |= names_a_path(&bare),
            Table::Entries => {
                let Some((key, _)) = bare.split_once('=') else {
                    continue;
                };
                // `name.version = "1.0"` says nothing about a path on its
                // own line; it stays the way it always was.
                if key.contains('.') {
                    continue;
                }
                let own = names_a_path(&bare);
                if depth > 0 {
                    open = Some((start, depth, own));
                } else if !own {
                    foreign.push(start..end);
                }
            }
        }
    }
    if let Table::Entry { start, own: false } = table {
        foreign.push(start..content.len());
    }
    foreign
}

/// The line with the text of its strings blanked and its comment cut, so
/// brackets and keys can be read off it.
fn without_strings_and_comment(line: &str) -> String {
    let mut bare = String::with_capacity(line.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in line.chars() {
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(q) if c == q => {
                quote = None;
                bare.push(c);
            }
            Some(_) => {}
            None if c == '#' => break,
            None => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                }
                bare.push(c);
            }
        }
    }
    bare
}

/// Whether the key `path` is set in `bare`.
fn names_a_path(bare: &str) -> bool {
    bare.split(['{', ',']).any(|field| {
        field
            .split_once('=')
            .is_some_and(|(key, _)| key.trim() == "path")
    })
}

/// The dotted parts of a table header, quotes respected:
/// `[target.'cfg(windows)'.dependencies]`.
fn header_segments(line: &str) -> Vec<String> {
    let mut segments = vec![String::new()];
    let mut quote: Option<char> = None;
    for c in line.trim().trim_start_matches('[').chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ']' => break,
            None if c == '.' => segments.push(String::new()),
            None if c.is_whitespace() => {}
            _ => segments.last_mut().expect("never empty").push(c),
        }
    }
    segments
}

/// Best-effort detection of the version string currently written in
/// the file. Tries the line-anchored package-version patterns first
/// (TOML `version = "X.Y.Z"`, JSON `"version": "X.Y.Z"`), then falls
/// back to the first quoted SemVer-shaped literal anywhere in the
/// content. Returns `None` when nothing plausible is found; callers
/// can use this for diagnostic output without depending on accuracy.
pub fn detect_version(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;

    for line in content.lines() {
        if let Some(v) = parse_package_version_line(line) {
            return Some(v);
        }
    }
    first_quoted_semver_in(&content)
}

fn parse_package_version_line(line: &str) -> Option<String> {
    let l = line.trim();
    // TOML-style: version = "X.Y.Z"
    if let Some(rest) = l.strip_prefix("version") {
        let rest = rest.trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            return read_quoted_semver(after_eq.trim_start());
        }
    }
    // JSON-style: "version": "X.Y.Z"
    if let Some(rest) = l.strip_prefix("\"version\"") {
        let rest = rest.trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            return read_quoted_semver(after_colon.trim_start());
        }
    }
    None
}

fn read_quoted_semver(s: &str) -> Option<String> {
    let (quote, rest) = if let Some(r) = s.strip_prefix('"') {
        ('"', r)
    } else {
        ('\'', s.strip_prefix('\'')?)
    };
    let end = rest.find(quote)?;
    let candidate = &rest[..end];
    if looks_like_semver(candidate) {
        Some(candidate.to_string())
    } else {
        None
    }
}

fn first_quoted_semver_in(content: &str) -> Option<String> {
    let bytes = content.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'"' || c == b'\'' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != c && bytes[j] != b'\n' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == c {
                if let Ok(s) = std::str::from_utf8(&bytes[i + 1..j]) {
                    if looks_like_semver(s) {
                        return Some(s.to_string());
                    }
                }
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    None
}

/// Accepts `MAJOR.MINOR.PATCH` with optional `-prerelease` / `+build`
/// suffix. Each numeric segment must be ASCII digits and non-empty.
fn looks_like_semver(s: &str) -> bool {
    let dot1 = match s.find('.') {
        Some(p) => p,
        None => return false,
    };
    let rest_after_major = &s[dot1 + 1..];
    let dot2 = match rest_after_major.find('.') {
        Some(p) => p,
        None => return false,
    };
    let major = &s[..dot1];
    let minor = &rest_after_major[..dot2];
    let patch_and_suffix = &rest_after_major[dot2 + 1..];

    if major.is_empty() || !major.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if minor.is_empty() || !minor.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let patch_digits: usize = patch_and_suffix
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .count();
    if patch_digits == 0 {
        return false;
    }
    let after_patch = &patch_and_suffix[patch_digits..];
    after_patch.is_empty() || after_patch.starts_with('-') || after_patch.starts_with('+')
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn bump_toml_package_version() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("Cargo.toml");
        fs::write(&path, "[package]\nname = \"test\"\nversion = \"0.1.0\"\n").unwrap();

        let result = bump_file(&path, "0.1.0", "0.2.0").unwrap();
        assert_eq!(result.replacements, 1);

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("version = \"0.2.0\""));
        assert!(content.contains("name = \"test\""));
    }

    #[test]
    fn bump_toml_catches_internal_dep_pin() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("Cargo.toml");
        fs::write(
            &path,
            "[package]\nname = \"joy-cli\"\nversion = \"0.8.4\"\n\n\
             [dependencies]\n\
             joy-core = { version = \"0.8.4\", path = \"../joy-core\" }\n\
             joy-ai = { version = \"0.8.4\", path = \"../joy-ai\" }\n",
        )
        .unwrap();

        let result = bump_file(&path, "0.8.4", "0.9.0").unwrap();
        assert_eq!(result.replacements, 3, "package + 2 deps");

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("joy-core = { version = \"0.9.0\""));
        assert!(content.contains("joy-ai = { version = \"0.9.0\""));
        assert!(content.contains("version = \"0.9.0\"\n\n[dependencies]"));
        assert!(!content.contains("0.8.4"));
    }

    /// Bump 0.25.6 to 0.25.7 in a `Cargo.toml` of this content.
    fn bumped(content: &str) -> (usize, String) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("Cargo.toml");
        fs::write(&path, content).unwrap();
        let result = bump_file(&path, "0.25.6", "0.25.7").unwrap();
        (result.replacements, fs::read_to_string(&path).unwrap())
    }

    /// JOY-031A-06: toml_edit carried joy's own number and was raised
    /// with it, release after release.
    #[test]
    fn a_foreign_crate_with_the_same_version_stays() {
        let (replacements, content) = bumped(
            "[package]\nname = \"joy-ai\"\nversion = \"0.25.6\"\n\n\
             [dependencies]\n\
             toml_edit = \"0.25.6\"\n\
             joy-core = { version = \"0.25.6\", path = \"../joy-core\" }\n\
             other = { version = \"0.25.6\", features = [\"path\"] } # path = no\n\n\
             [target.'cfg(windows)'.dev-dependencies]\n\
             third = '0.25.6'\n\n\
             [package.metadata.tool]\npin = \"0.25.6\"\n",
        );
        assert_eq!(replacements, 3, "package, joy-core, metadata: {content}");
        assert!(content.contains("version = \"0.25.7\"\n\n[dependencies]"));
        assert!(content.contains("toml_edit = \"0.25.6\"\n"));
        assert!(content.contains("joy-core = { version = \"0.25.7\", path"));
        assert!(content.contains("other = { version = \"0.25.6\", features"));
        assert!(content.contains("third = '0.25.6'"));
        assert!(content.contains("pin = \"0.25.7\""));
    }

    #[test]
    fn an_entry_over_several_lines_is_read_as_one() {
        let (replacements, content) = bumped(
            "[workspace.dependencies]\n\
             own = { version = \"0.25.6\", features = [\n    \"a\",\n    \"b\",\n], path = \"own\" }\n\
             foreign = { version = \"0.25.6\", features = [\n    \"path\",\n] }\n\
             last = { version = \"0.25.6\", path = \"last\" }\n",
        );
        assert_eq!(replacements, 2, "{content}");
        assert!(content.contains("own = { version = \"0.25.7\""));
        assert!(content.contains("foreign = { version = \"0.25.6\""));
        assert!(content.contains("last = { version = \"0.25.7\""));
    }

    #[test]
    fn a_dependency_with_a_table_of_its_own_is_read_whole() {
        let (replacements, content) = bumped(
            "[dependencies.own]\nversion = \"0.25.6\"\npath = \"../own\"\n\n\
             [dependencies.foreign]\nversion = \"0.25.6\"\nfeatures = [\"x\"]\n\n\
             [package]\nversion = \"0.25.6\"\n\n\
             [build-dependencies.tail]\nversion = \"0.25.6\"\n",
        );
        assert_eq!(replacements, 2, "{content}");
        assert!(content.contains("[dependencies.own]\nversion = \"0.25.7\""));
        assert!(content.contains("[dependencies.foreign]\nversion = \"0.25.6\""));
        assert!(content.contains("[package]\nversion = \"0.25.7\""));
        assert!(content.contains("[build-dependencies.tail]\nversion = \"0.25.6\""));
    }

    #[test]
    fn bump_json() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("package.json");
        fs::write(
            &path,
            "{\n  \"name\": \"app\",\n  \"version\": \"1.0.0\"\n}\n",
        )
        .unwrap();

        let result = bump_file(&path, "1.0.0", "1.1.0").unwrap();
        assert_eq!(result.replacements, 1);

        assert!(fs::read_to_string(&path).unwrap().contains("\"1.1.0\""));
    }

    #[test]
    fn bump_yaml_quoted_string() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("pubspec.yaml");
        fs::write(&path, "name: app\nversion: '0.1.0'\n").unwrap();

        let result = bump_file(&path, "0.1.0", "0.2.0").unwrap();
        assert_eq!(result.replacements, 1);

        assert!(fs::read_to_string(&path).unwrap().contains("'0.2.0'"));
    }

    #[test]
    fn bump_does_not_touch_unrelated_versions() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("Cargo.toml");
        fs::write(
            &path,
            "[package]\nversion = \"0.8.4\"\n\n\
             [dependencies]\nserde = \"1.0.0\"\ntokio = { version = \"1.2.3\" }\n",
        )
        .unwrap();

        let result = bump_file(&path, "0.8.4", "0.9.0").unwrap();
        assert_eq!(result.replacements, 1);

        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("serde = \"1.0.0\""));
        assert!(content.contains("tokio = { version = \"1.2.3\" }"));
    }

    #[test]
    fn bump_file_with_no_match_returns_zero() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("other.toml");
        fs::write(&path, "[settings]\nname = \"x\"\n").unwrap();

        let result = bump_file(&path, "0.1.0", "0.2.0").unwrap();
        assert_eq!(result.replacements, 0);
    }

    #[test]
    fn detect_version_toml() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("Cargo.toml");
        fs::write(&path, "[package]\nname = \"x\"\nversion = \"0.1.0\"\n").unwrap();
        assert_eq!(detect_version(&path).as_deref(), Some("0.1.0"));
    }

    #[test]
    fn detect_version_json() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("package.json");
        fs::write(
            &path,
            "{\n  \"name\": \"app\",\n  \"version\": \"1.2.3\"\n}\n",
        )
        .unwrap();
        assert_eq!(detect_version(&path).as_deref(), Some("1.2.3"));
    }

    #[test]
    fn detect_version_prefers_package_field_over_deps() {
        // Workspace deps appear before the package version: the line-
        // anchored pass picks the package field rather than the first
        // matching quoted string anywhere in the file.
        let dir = tempdir().unwrap();
        let path = dir.path().join("Cargo.toml");
        fs::write(
            &path,
            "[workspace.dependencies]\n\
             serde = \"1.0.0\"\n\n\
             [package]\nname = \"x\"\nversion = \"0.5.0\"\n",
        )
        .unwrap();
        assert_eq!(detect_version(&path).as_deref(), Some("0.5.0"));
    }

    #[test]
    fn detect_version_falls_back_to_first_quoted_semver() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("oddball.txt");
        fs::write(&path, "release: \"2.3.4\"\nfoo: 1\n").unwrap();
        assert_eq!(detect_version(&path).as_deref(), Some("2.3.4"));
    }

    #[test]
    fn detect_version_handles_prerelease_suffix() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("Cargo.toml");
        fs::write(&path, "version = \"1.0.0-beta.1\"\n").unwrap();
        assert_eq!(detect_version(&path).as_deref(), Some("1.0.0-beta.1"));
    }

    #[test]
    fn detect_version_returns_none_when_nothing_matches() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("plain.txt");
        fs::write(&path, "no version here\n").unwrap();
        assert!(detect_version(&path).is_none());
    }

    #[test]
    fn detect_version_ignores_two_digit_strings() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nope.toml");
        fs::write(&path, "[deps]\nfoo = \"1.0\"\n").unwrap();
        assert!(detect_version(&path).is_none());
    }

    #[test]
    fn bump_all_with_glob() {
        let dir = tempdir().unwrap();
        let crates = dir.path().join("crates");
        fs::create_dir_all(crates.join("a")).unwrap();
        fs::create_dir_all(crates.join("b")).unwrap();
        fs::write(
            crates.join("a/Cargo.toml"),
            "[package]\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            crates.join("b/Cargo.toml"),
            "[package]\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let files = vec![VersionFile {
            path: "crates/*/Cargo.toml".into(),
        }];
        let results = bump_all(dir.path(), &files, "0.1.0", "0.2.0").unwrap();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| r.replacements == 1));
    }

    #[test]
    fn a_pattern_that_leaves_the_project_changes_nothing() {
        let outer = tempdir().unwrap();
        let project = outer.path().join("mine");
        let other = outer.path().join("theirs");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&other).unwrap();
        let foreign = other.join("Cargo.toml");
        fs::write(&foreign, "version = \"0.1.0\"\n").unwrap();

        for pattern in ["../theirs/Cargo.toml", "../*/Cargo.toml"] {
            let err = bump_all(
                &project,
                &[VersionFile {
                    path: pattern.to_string(),
                }],
                "0.1.0",
                "0.2.0",
            )
            .unwrap_err();
            assert!(err.to_string().contains("leaves the project"), "{err}");
        }
        let absolute = foreign.to_string_lossy().to_string();
        assert!(bump_all(
            &project,
            &[VersionFile { path: absolute }],
            "0.1.0",
            "0.2.0"
        )
        .is_err());
        assert_eq!(
            fs::read_to_string(&foreign).unwrap(),
            "version = \"0.1.0\"\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_project_is_not_bumped() {
        let outer = tempdir().unwrap();
        let project = outer.path().join("mine");
        fs::create_dir_all(&project).unwrap();
        let foreign = outer.path().join("Cargo.toml");
        fs::write(&foreign, "version = \"0.1.0\"\n").unwrap();
        std::os::unix::fs::symlink(&foreign, project.join("Cargo.toml")).unwrap();

        assert!(bump_all(
            &project,
            &[VersionFile {
                path: "Cargo.toml".into()
            }],
            "0.1.0",
            "0.2.0"
        )
        .is_err());
        assert_eq!(
            fs::read_to_string(&foreign).unwrap(),
            "version = \"0.1.0\"\n"
        );
    }
}
