// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Lint: the release publishes the workspace crate by crate, and `cargo publish
//! -p <crate>` resolves every versioned dependency against crates.io. A crate
//! whose internal dependency is not uploaded yet fails mid-release, after
//! earlier crates are irreversibly published. The justfile's `publish-crates`
//! list must put dependents after dependencies; this test reads the list and
//! the manifests.
//!
//! Versions must also agree after a bump. `joy release bump` rewrites versions
//! only in `release.version-files` (.joy/project.yaml), so a published crate in
//! no version file keeps its old version while dependents move past it. Such
//! crates inherit: `version.workspace = true` from the root
//! `[workspace.package]` (in the list) and joy-core pins from
//! `[workspace.dependencies]`. `every_published_crate_has_its_version_bumped`
//! holds this.
//!
//! A green `cargo publish --workspace --dry-run` proves none of it: it verifies
//! crates against locally packaged siblings, while `just publish-crates` runs
//! `cargo publish -p <crate>` against crates.io. A per crate dry run only
//! passes when the internal dependencies are already on crates.io at exactly
//! this version.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[test]
fn every_crate_is_published_after_the_crates_it_depends_on() {
    let root = workspace_root();
    let justfile = root.join("justfile");
    let Ok(text) = std::fs::read_to_string(&justfile) else {
        // A packaged crate carries no justfile; there is nothing to
        // check then and nothing to fail either.
        return;
    };
    let order = publish_list(&text).expect("the publish-crates recipe names a `crates=(...)` list");
    let position: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(i, name)| (name.as_str(), i))
        .collect();

    let mut violations = Vec::new();
    for (index, crate_name) in order.iter().enumerate() {
        let manifest = match crate_name.as_str() {
            "joy-plugin-sdk" => root.join("plugins/sdk/Cargo.toml"),
            name => root.join("crates").join(name).join("Cargo.toml"),
        };
        let text = std::fs::read_to_string(&manifest)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", manifest.display()));
        for Dependency {
            name: dependency, ..
        } in internal_dependencies(&text)
        {
            // Only this workspace's own crates: joy-crypt and joy-token
            // come from a sibling repository and are published on their
            // own schedule, so this list says nothing about them.
            if !root.join("crates").join(&dependency).is_dir() {
                continue;
            }
            match position.get(dependency.as_str()) {
                Some(&at) if at < index => {}
                Some(&at) => violations.push(format!(
                    "  {crate_name} (position {index}) depends on {dependency}, \
                     which publish-crates uploads later (position {at})"
                )),
                None => violations.push(format!(
                    "  {crate_name} depends on the workspace crate {dependency}, \
                     which publish-crates never uploads"
                )),
            }
        }
    }
    assert!(
        violations.is_empty(),
        "publish-crates would fail halfway through the next release:\n{}\n\
         Move the dependency ahead of its dependent in the justfile's `crates=(...)` list.",
        violations.join("\n")
    );
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/<name>/ sits two levels below the workspace root")
        .to_path_buf()
}

/// The crate names of the `crates=(a b c)` line in `publish-crates`.
fn publish_list(justfile: &str) -> Option<Vec<String>> {
    let line = justfile
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("crates=("))?;
    let inner = line.trim_start_matches("crates=(").trim_end_matches(')');
    Some(inner.split_whitespace().map(str::to_string).collect())
}

struct Dependency {
    name: String,
    /// Where the version requirement of this edge is written: in this
    /// manifest (`Pinned`), in the workspace manifest (`Inherited`), or
    /// nowhere (`PathOnly`, which cargo refuses to publish at all).
    pin: Pin,
}

#[derive(PartialEq)]
enum Pin {
    Pinned,
    Inherited,
    PathOnly,
}

/// The `joy-*` crates a manifest depends on for its BUILD, of which the caller
/// keeps the workspace's own. `[dev-dependencies]` are left out: cargo strips
/// them from the published manifest.
fn internal_dependencies(manifest: &str) -> Vec<Dependency> {
    let mut deps = Vec::new();
    let mut in_dependencies = false;
    for line in manifest.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_dependencies = section.ends_with("dependencies") && !section.contains("dev-");
            continue;
        }
        if !in_dependencies || line.starts_with('#') {
            continue;
        }
        let Some((name, rest)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if !name.starts_with("joy-") {
            continue;
        }
        let pin = if rest.contains("workspace = true") {
            Pin::Inherited
        } else if rest.contains("version") {
            Pin::Pinned
        } else if rest.contains("path") {
            Pin::PathOnly
        } else {
            continue;
        };
        deps.push(Dependency {
            name: name.to_string(),
            pin,
        });
    }
    deps
}

/// The other half of the justfile's rule "Every workspace member is either in
/// this list or carries publish = false". The order test only sees crates a
/// published crate depends on, so a member nothing depends on would escape
/// both. This test reads the workspace members.
#[test]
fn every_workspace_member_is_published_or_marked_unpublishable() {
    let root = workspace_root();
    let Ok(justfile) = std::fs::read_to_string(root.join("justfile")) else {
        // A packaged crate carries no justfile, and no workspace either.
        return;
    };
    let order =
        publish_list(&justfile).expect("the publish-crates recipe names a `crates=(...)` list");
    let workspace =
        std::fs::read_to_string(root.join("Cargo.toml")).expect("the workspace manifest");

    let mut missing = Vec::new();
    for member in workspace_members(&workspace) {
        let manifest = root.join(&member).join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", manifest.display()));
        // The package name out of the manifest, not the directory the
        // manifest lies in: cargo uploads the name and the publish list
        // names it, and the two need not equal the directory.
        let name = package_name(&text)
            .unwrap_or_else(|| panic!("{} names no package", manifest.display()));
        if order.contains(&name) {
            continue;
        }
        if publishes(&text) {
            missing.push(format!(
                "  {name} ({member}) is a workspace member that publish-crates never \
                 uploads and that carries no `publish = false`"
            ));
        }
    }
    assert!(
        missing.is_empty(),
        "the publishable crate set and the publish-crates list disagree:\n{}\n\
         Add the crate to the justfile's `crates=(...)` list in dependency order, \
         or give its manifest `publish = false`.",
        missing.join("\n")
    );
}

/// The `members = [...]` paths of the workspace manifest, in the multi line
/// form and the inline `members = ["a", "b"]` form (which a line oriented
/// reader would swallow whole).
fn workspace_members(manifest: &str) -> Vec<String> {
    let mut members = Vec::new();
    let mut in_members = false;
    for line in manifest.lines().map(str::trim) {
        let mut rest = line;
        if !in_members {
            let Some(after) = line
                .strip_prefix("members")
                .map(str::trim_start)
                .and_then(|a| a.strip_prefix('='))
                .map(str::trim_start)
                .and_then(|a| a.strip_prefix('['))
            else {
                continue;
            };
            in_members = true;
            rest = after;
        }
        let end = rest.find(']');
        let body = match end {
            Some(at) => &rest[..at],
            None => rest,
        };
        for entry in body.split(',') {
            let path = entry.trim().trim_matches('"');
            if !path.is_empty() && !path.starts_with('#') {
                members.push(path.to_string());
            }
        }
        if end.is_some() {
            break;
        }
    }
    members
}

fn package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for line in manifest.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_package = section == "package";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(value) = line
            .strip_prefix("name")
            .map(str::trim_start)
            .and_then(|v| v.strip_prefix('='))
        {
            return Some(value.trim().trim_matches('"').to_string());
        }
    }
    None
}

/// Whether a manifest would be uploaded by `cargo publish`, that is,
/// whether it lacks `publish = false`.
fn publishes(manifest: &str) -> bool {
    !manifest
        .lines()
        .map(str::trim)
        .any(|line| line.starts_with("publish") && line.contains("false"))
}

/// `joy release bump` (joy-core/src/version_bump.rs) replaces quoted
/// occurrences of the current version in `release.version-files`
/// (.joy/project.yaml) only. So every version literal a published crate ships
/// (its `[package] version` and each workspace dependency requirement) must be
/// in one of those files or inherited from the root manifest, which is in the
/// list (`version.workspace = true`, `<dep> = { workspace = true }`).
#[test]
fn every_published_crate_has_its_version_bumped() {
    let root = workspace_root();
    let Ok(justfile) = std::fs::read_to_string(root.join("justfile")) else {
        // A packaged crate carries no justfile, and no workspace either.
        return;
    };
    if !root.join(".joy").join("project.yaml").is_file() {
        // Nor a joy project: this is a source tree check.
        return;
    }
    let order =
        publish_list(&justfile).expect("the publish-crates recipe names a `crates=(...)` list");
    let workspace =
        std::fs::read_to_string(root.join("Cargo.toml")).expect("the workspace manifest");
    let configured = joy_core::version_files::version_files_get(&root)
        .expect("release.version-files in .joy/project.yaml");
    let bumped = |path: &str| configured.iter().any(|entry| covers(entry, path));
    // Every inherited literal lives here, so nothing inherits its way
    // out of the rule.
    let root_is_bumped = bumped("Cargo.toml");

    // The manifest path per package name, so a crate whose directory
    // differs from its name is still looked up by the name the publish
    // list uses.
    let mut manifest_of: HashMap<String, String> = HashMap::new();
    for member in workspace_members(&workspace) {
        let manifest = root.join(&member).join("Cargo.toml");
        let text = std::fs::read_to_string(&manifest)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", manifest.display()));
        if let Some(name) = package_name(&text) {
            manifest_of.insert(name, format!("{member}/Cargo.toml"));
        }
    }

    let mut stale = Vec::new();
    for crate_name in &order {
        let Some(path) = manifest_of.get(crate_name) else {
            continue;
        };
        let text = std::fs::read_to_string(root.join(path))
            .unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
        let own_is_bumped = bumped(path);
        // The two ways are exclusive: a manifest that inherits carries no
        // literal, so its version rides on the root manifest alone. Checking
        // `own_is_bumped` first would pass a crate in BOTH the list and
        // `[workspace.package]` while the root manifest is in no list.
        let inherits = inherits_version(&text);
        if !version_moves_with_the_bump(inherits, own_is_bumped, root_is_bumped) {
            stale.push(if inherits {
                format!(
                    "  {path}: it inherits its `version` from the root manifest, \
                     which is in no file the bump rewrites"
                )
            } else {
                format!(
                    "  {path}: its own `version` is a literal in a file the bump does not rewrite"
                )
            });
        }
        for dependency in internal_dependencies(&text) {
            if !root.join("crates").join(&dependency.name).is_dir() {
                // A sibling repository's crate, published on its own
                // schedule and never bumped by this project.
                continue;
            }
            let covered = match dependency.pin {
                Pin::Inherited => root_is_bumped,
                Pin::Pinned => own_is_bumped,
                // No requirement to go stale. cargo refuses to publish
                // such an edge for a different reason, and says so.
                Pin::PathOnly => true,
            };
            if !covered {
                stale.push(format!(
                    "  {path}: its `{}` requirement is a literal in a file the bump does not rewrite",
                    dependency.name
                ));
            }
        }
    }
    assert!(
        stale.is_empty(),
        "these version literals stay behind when `joy release bump` runs, so the next \
         release resolves a dependency that was never uploaded:\n{}\n\
         Add the manifest to release.version-files in .joy/project.yaml \
         (`joy project set release.version-files --add <path>`), or let the literal \
         inherit from the root manifest, which is in that list \
         (`version.workspace = true`, `<dep> = {{ workspace = true }}`).",
        stale.join("\n")
    );
}

/// Whether `joy release bump` moves one crate's own version, given whether it
/// inherits and whether its manifest and the root manifest are in
/// `release.version-files`. An inheriting manifest holds no literal, so only
/// the root's entry counts; a manifest that spells the version out is not
/// helped by the root's entry.
fn version_moves_with_the_bump(inherits: bool, own_is_bumped: bool, root_is_bumped: bool) -> bool {
    if inherits {
        root_is_bumped
    } else {
        own_is_bumped
    }
}

/// Held on its own, because the real tree has no such crate: with
/// `own_is_bumped || (inherits && root_is_bumped)` a crate in the list that
/// also inherits would pass while the root manifest is in no list, and the bump
/// would rewrite nothing.
#[test]
fn a_crate_that_inherits_its_version_rides_on_the_root_manifest_alone() {
    assert!(
        !version_moves_with_the_bump(true, true, false),
        "an inheriting crate in the list is still stale while the root manifest is out of it"
    );
    assert!(version_moves_with_the_bump(true, false, true));
    assert!(version_moves_with_the_bump(false, true, false));
    assert!(
        !version_moves_with_the_bump(false, false, true),
        "a literal in a crate's own manifest is not rewritten by the root manifest's entry"
    );
}

/// Whether a `[package]` takes its version from `[workspace.package]`
/// rather than spelling it out: `version.workspace = true` and
/// `version = { workspace = true }` are the two spellings cargo takes.
fn inherits_version(manifest: &str) -> bool {
    let mut in_package = false;
    for line in manifest.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            in_package = section == "package";
            continue;
        }
        if !in_package || !line.starts_with("version") {
            continue;
        }
        if line.contains("workspace") && line.contains("true") {
            return true;
        }
    }
    false
}

/// Whether a `release.version-files` entry names `path`. Entries are
/// plain paths here; a single `*` is honoured because the bump reader
/// expands globs (version_bump.rs `expand_glob`).
fn covers(entry: &str, path: &str) -> bool {
    match entry.split_once('*') {
        None => entry == path,
        Some((prefix, suffix)) => {
            path.len() >= prefix.len() + suffix.len()
                && path.starts_with(prefix)
                && path.ends_with(suffix)
                && !path[prefix.len()..path.len() - suffix.len()].contains('/')
        }
    }
}
