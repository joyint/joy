// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::error::JoyError;

pub const JOY_DIR: &str = ".joy";
pub const CONFIG_FILE: &str = "config.yaml";
pub const CONFIG_DEFAULTS_FILE: &str = "config.defaults.yaml";
pub const PROJECT_FILE: &str = "project.yaml";
pub const PROJECT_DEFAULTS_FILE: &str = "project.defaults.yaml";
/// joy's recommendation as it is written to [`PROJECT_DEFAULTS_FILE`] at
/// init, for a checkout that has no such file.
const EMBEDDED_PROJECT_DEFAULTS: &str = include_str!("../data/project.defaults.yaml");
pub const CREDENTIALS_FILE: &str = "credentials.yaml";
pub const ITEMS_DIR: &str = "items";
/// Job items live apart from product items: deletable without touching
/// the backlog, invisible to default views, lower merge contention.
/// The `-JOB-` ID segment routes between the two directories (JOY-01FE-37).
pub const JOBS_DIR: &str = "jobs";
pub const MILESTONES_DIR: &str = "milestones";
/// Saved boards, one file each (JOY-02E8-AC). Under `config/`: they are
/// configuration, and the single files `config.yaml` and
/// `config.defaults.yaml` stay where they are.
pub const BOARDS_DIR: &str = "config/boards";
pub const AI_DIR: &str = "ai";
pub const AI_AGENTS_DIR: &str = "ai/agents";
pub const AI_JOBS_DIR: &str = "ai/jobs";
pub const LOG_DIR: &str = "logs";
pub const RELEASES_DIR: &str = "releases";

pub fn joy_dir(root: &Path) -> PathBuf {
    root.join(JOY_DIR)
}

pub fn is_initialized(root: &Path) -> bool {
    let dir = joy_dir(root);
    let has_config = dir.join(CONFIG_FILE).is_file() || dir.join(CONFIG_DEFAULTS_FILE).is_file();
    has_config && dir.join(PROJECT_FILE).is_file()
}

/// Walk up from `start` looking for a `.joy/` directory.
pub fn find_project_root(start: &Path) -> Option<PathBuf> {
    let mut current = start.to_path_buf();
    loop {
        if is_initialized(&current) {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

pub fn write_yaml<T: Serialize>(path: &Path, value: &T) -> Result<(), JoyError> {
    let yaml = serde_yaml_ng::to_string(value)?;
    std::fs::write(path, yaml).map_err(|e| JoyError::WriteFile {
        path: path.to_path_buf(),
        source: e,
    })
}

/// Write YAML while preserving top-level fields not in the struct.
/// Reads the existing file, takes all modeled fields from the struct,
/// and preserves any top-level keys that the struct doesn't know about.
pub fn write_yaml_preserve<T: Serialize>(path: &Path, value: &T) -> Result<(), JoyError> {
    use serde_yaml_ng::Value;

    let new_value: Value = serde_yaml_ng::to_value(value)?;

    let merged = if path.is_file() {
        let existing_str = std::fs::read_to_string(path).map_err(|e| JoyError::ReadFile {
            path: path.to_path_buf(),
            source: e,
        })?;
        if let Ok(existing) = serde_yaml_ng::from_str::<Value>(&existing_str) {
            if let (Value::Mapping(existing_map), Value::Mapping(new_map)) = (existing, &new_value)
            {
                // Start with the struct's values (authoritative for modeled fields)
                let mut result = new_map.clone();
                // Add back any top-level keys from the original that the struct doesn't have
                for (key, val) in existing_map {
                    if !result.contains_key(&key) {
                        result.insert(key, val);
                    }
                }
                Value::Mapping(result)
            } else {
                new_value
            }
        } else {
            new_value
        }
    } else {
        new_value
    };

    let yaml = serde_yaml_ng::to_string(&merged)?;
    std::fs::write(path, yaml).map_err(|e| JoyError::WriteFile {
        path: path.to_path_buf(),
        source: e,
    })
}

/// Returns the path to the personal global config: ~/.config/joy/config.yaml
/// (Windows: %APPDATA%\joy\config.yaml).
pub fn global_config_path() -> PathBuf {
    config_base_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("joy")
        .join("config.yaml")
}

/// Personal STATE base dir (logs, telemetry, caches that may be lost):
/// `$XDG_STATE_HOME`, else on Windows `%LOCALAPPDATA%` (fallback
/// `%USERPROFILE%\AppData\Local`), else on Unix `$HOME/.local/state`.
/// The telemetry file sink writes under `<state>/joy/` (JOY-0266-CA).
pub fn state_base_dir() -> Option<PathBuf> {
    resolve_base_dir(
        std::env::var("XDG_STATE_HOME").ok(),
        std::env::var("LOCALAPPDATA").ok(),
        std::env::var("HOME").ok(),
        std::env::var("USERPROFILE").ok(),
        cfg!(windows),
        "Local",
        ".local/state",
    )
}

/// Personal config base dir: `$XDG_CONFIG_HOME`, else on Windows `%APPDATA%`
/// (fallback `%USERPROFILE%\AppData\Roaming`), else on Unix `$HOME/.config`.
fn config_base_dir() -> Option<PathBuf> {
    resolve_base_dir(
        std::env::var("XDG_CONFIG_HOME").ok(),
        std::env::var("APPDATA").ok(),
        std::env::var("HOME").ok(),
        std::env::var("USERPROFILE").ok(),
        cfg!(windows),
        "Roaming",
        ".config",
    )
}

/// Returns the path to the personal per-project config: .joy/config.yaml
pub fn local_config_path(root: &Path) -> PathBuf {
    joy_dir(root).join(CONFIG_FILE)
}

/// Returns the path to the committed project defaults: .joy/config.defaults.yaml
pub fn defaults_config_path(root: &Path) -> PathBuf {
    joy_dir(root).join(CONFIG_DEFAULTS_FILE)
}

pub fn project_defaults_path(root: &Path) -> PathBuf {
    joy_dir(root).join(PROJECT_DEFAULTS_FILE)
}

/// Cross-platform base-directory resolver. Pure (no env access) so the
/// Windows branches are unit-testable on any host OS. See JOY-01A2-96.
///
/// `xdg` (the relevant `XDG_*_HOME` value) wins on every platform when set.
/// On Windows the base is `win_app_data` (`%LOCALAPPDATA%` for state,
/// `%APPDATA%` for config), falling back to
/// `<USERPROFILE|HOME>\AppData\<win_fallback>`. On Unix the base is
/// `<HOME>/<unix_subdir>`. Empty env values are ignored. Returns `None`
/// only when nothing resolves.
pub(crate) fn resolve_base_dir(
    xdg: Option<String>,
    win_app_data: Option<String>,
    home: Option<String>,
    user_profile: Option<String>,
    is_windows: bool,
    win_fallback: &str,
    unix_subdir: &str,
) -> Option<PathBuf> {
    let nonempty = |v: Option<String>| v.filter(|s| !s.is_empty());

    if let Some(xdg) = nonempty(xdg) {
        return Some(PathBuf::from(xdg));
    }

    if is_windows {
        if let Some(app_data) = nonempty(win_app_data) {
            return Some(PathBuf::from(app_data));
        }
        let base = nonempty(user_profile).or_else(|| nonempty(home))?;
        return Some(PathBuf::from(base).join("AppData").join(win_fallback));
    }

    Some(PathBuf::from(nonempty(home)?).join(unix_subdir))
}

#[cfg(test)]
mod platform_dir_tests {
    use super::*;

    fn s(v: &str) -> Option<String> {
        Some(v.to_string())
    }

    #[test]
    fn xdg_wins_on_all_platforms() {
        for win in [false, true] {
            let d = resolve_base_dir(
                s("/xdg"),
                s("C:\\AppData"),
                s("/home/u"),
                None,
                win,
                "Local",
                ".local/state",
            );
            assert_eq!(d, Some(PathBuf::from("/xdg")));
        }
    }

    #[test]
    fn unix_uses_home_subdir() {
        let state = resolve_base_dir(
            None,
            None,
            s("/home/u"),
            None,
            false,
            "Local",
            ".local/state",
        );
        assert_eq!(state, Some(PathBuf::from("/home/u/.local/state")));
        let cfg = resolve_base_dir(None, None, s("/home/u"), None, false, "Roaming", ".config");
        assert_eq!(cfg, Some(PathBuf::from("/home/u/.config")));
    }

    #[test]
    fn windows_uses_app_data() {
        let state = resolve_base_dir(
            None,
            s("C:\\Users\\u\\AppData\\Local"),
            None,
            s("C:\\Users\\u"),
            true,
            "Local",
            ".local/state",
        );
        assert_eq!(state, Some(PathBuf::from("C:\\Users\\u\\AppData\\Local")));
        let cfg = resolve_base_dir(
            None,
            s("C:\\Users\\u\\AppData\\Roaming"),
            None,
            s("C:\\Users\\u"),
            true,
            "Roaming",
            ".config",
        );
        assert_eq!(cfg, Some(PathBuf::from("C:\\Users\\u\\AppData\\Roaming")));
    }

    #[test]
    fn windows_falls_back_to_user_profile_then_home() {
        let via_profile = resolve_base_dir(
            None,
            None,
            None,
            s("C:\\Users\\u"),
            true,
            "Local",
            ".local/state",
        );
        assert_eq!(
            via_profile,
            Some(PathBuf::from("C:\\Users\\u").join("AppData").join("Local"))
        );
        let via_home = resolve_base_dir(
            None,
            None,
            s("C:\\Users\\u"),
            None,
            true,
            "Roaming",
            ".config",
        );
        assert_eq!(
            via_home,
            Some(
                PathBuf::from("C:\\Users\\u")
                    .join("AppData")
                    .join("Roaming")
            )
        );
    }

    #[test]
    fn empty_values_ignored_and_none_when_unresolvable() {
        assert_eq!(
            resolve_base_dir(s(""), s(""), s(""), s(""), false, "Local", ".local/state"),
            None
        );
        assert_eq!(
            resolve_base_dir(s(""), s(""), s(""), s(""), true, "Local", ".local/state"),
            None
        );
        assert_eq!(
            resolve_base_dir(None, None, None, None, true, "Roaming", ".config"),
            None
        );
    }
}

/// Recursively merge `overlay` into `base`. Object keys are merged; all other
/// types are replaced.
/// Recursively merge `overlay` into `base` (public for use by config validation).
pub fn deep_merge_value(base: &mut serde_json::Value, overlay: &serde_json::Value) {
    deep_merge(base, overlay);
}

fn deep_merge(base: &mut serde_json::Value, overlay: &serde_json::Value) {
    if let (Some(base_map), Some(overlay_map)) = (base.as_object_mut(), overlay.as_object()) {
        for (key, value) in overlay_map {
            if let Some(existing) = base_map.get_mut(key) {
                deep_merge(existing, value);
            } else {
                base_map.insert(key.clone(), value.clone());
            }
        }
    } else {
        *base = overlay.clone();
    }
}

/// Read a YAML file as a serde_json::Value, returning None if the file does not exist.
fn read_yaml_value(path: &Path) -> Option<serde_json::Value> {
    let content = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_yaml_ng::from_str(&content).ok()?;
    // Empty YAML files deserialize as null -- treat them as absent
    if value.is_null() {
        return None;
    }
    Some(value)
}

/// Load project config by merging four layers (code defaults < project defaults
/// < global personal < local personal).
pub fn load_config() -> crate::model::Config {
    let cwd = match std::env::current_dir() {
        Ok(p) => p,
        Err(_) => return crate::model::Config::default(),
    };
    let root = match find_project_root(&cwd) {
        Some(r) => r,
        None => return crate::model::Config::default(),
    };

    // Layer 4: code defaults
    let mut merged: serde_json::Value =
        serde_json::to_value(crate::model::Config::default()).unwrap_or_default();

    // Layer 3: project defaults (.joy/config.defaults.yaml)
    if let Some(defaults) = read_yaml_value(&defaults_config_path(&root)) {
        deep_merge(&mut merged, &defaults);
    }

    // Layer 2: global personal (~/.config/joy/config.yaml)
    if let Some(global) = read_yaml_value(&global_config_path()) {
        deep_merge(&mut merged, &global);
    }

    // Layer 1: local personal (.joy/config.yaml)
    if let Some(local) = read_yaml_value(&local_config_path(&root)) {
        deep_merge(&mut merged, &local);
    }

    match serde_json::from_value(merged) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("Warning: config has invalid values, using defaults: {e}");
            crate::model::Config::default()
        }
    }
}

/// Load only the user-set config values (personal local + global, no defaults).
/// Returns an empty object if no personal config exists.
pub fn load_personal_config_value() -> serde_json::Value {
    let cwd = match std::env::current_dir() {
        Ok(p) => p,
        Err(_) => return serde_json::json!({}),
    };
    let root = match find_project_root(&cwd) {
        Some(r) => r,
        None => return serde_json::json!({}),
    };

    let mut merged = serde_json::json!({});

    if let Some(global) = read_yaml_value(&global_config_path()) {
        deep_merge(&mut merged, &global);
    }
    if let Some(local) = read_yaml_value(&local_config_path(&root)) {
        deep_merge(&mut merged, &local);
    }

    merged
}

/// Load the merged config as a serde_json::Value (preserves arbitrary keys).
pub fn load_config_value() -> serde_json::Value {
    let cwd = match std::env::current_dir() {
        Ok(p) => p,
        Err(_) => return serde_json::to_value(crate::model::Config::default()).unwrap_or_default(),
    };
    let root = match find_project_root(&cwd) {
        Some(r) => r,
        None => return serde_json::to_value(crate::model::Config::default()).unwrap_or_default(),
    };

    let mut merged: serde_json::Value =
        serde_json::to_value(crate::model::Config::default()).unwrap_or_default();

    if let Some(defaults) = read_yaml_value(&defaults_config_path(&root)) {
        deep_merge(&mut merged, &defaults);
    }
    if let Some(global) = read_yaml_value(&global_config_path()) {
        deep_merge(&mut merged, &global);
    }
    if let Some(local) = read_yaml_value(&local_config_path(&root)) {
        deep_merge(&mut merged, &local);
    }

    merged
}

pub fn read_yaml<T: DeserializeOwned>(path: &Path) -> Result<T, JoyError> {
    let bytes = std::fs::read(path).map_err(|e| JoyError::ReadFile {
        path: path.to_path_buf(),
        source: e,
    })?;
    yaml_from_bytes(path, bytes)
}

/// The second half of [`read_yaml`], for a caller that already holds the
/// file's bytes: `path` only names the file in an error.
pub(crate) fn yaml_from_bytes<T: DeserializeOwned>(
    path: &Path,
    bytes: Vec<u8>,
) -> Result<T, JoyError> {
    // ADR-040: item / file content can be a JOYCRYPT blob on disk.
    // The active session's zone keys live in a thread-local context
    // populated by joy-cli after passphrase verification. If the
    // blob's zone is not in that context, surface ZoneAccessDenied
    // rather than a YAML parse error.
    let plaintext = if joy_crypt::zone::looks_like_blob(&bytes) {
        let (_zone, plain) = joy_crypt::zone::decrypt_blob(crate::crypt::active_zone_key, &bytes)?;
        plain
    } else {
        bytes
    };
    serde_yaml_ng::from_slice(&plaintext).map_err(|e| JoyError::YamlParse {
        path: path.to_path_buf(),
        source: e,
    })
}

/// Read project.yaml from an explicit path, applying schema migrations.
///
/// All Project deserialisation paths must funnel through this function
/// (or [`load_project`]) so legacy auth-field renames are picked up
/// uniformly. When a migration changes the parsed value, a one-line
/// deprecation warning is emitted to stderr pointing at `joy update`.
/// The on-disk file is not rewritten - persistence is explicit (per
/// ADR-035). The warning is emitted at most once per process so a
/// single command run does not flood stderr even when multiple code
/// paths load project.yaml.
pub fn read_project(
    project_path: &Path,
) -> Result<crate::model::project::Project, crate::error::JoyError> {
    let content = std::fs::read_to_string(project_path).map_err(|e| JoyError::ReadFile {
        path: project_path.to_path_buf(),
        source: e,
    })?;
    let (mut project, listed) = parse_project_and_member_ids(&content, project_path)?;
    if let Some(ids) = listed {
        // `<root>/.joy/project.yaml`: the member files sit next to it.
        let root = project_path
            .parent()
            .and_then(Path::parent)
            .unwrap_or_else(|| Path::new("."));
        let shape = project.member_file_shape();
        project.replace_members(crate::member_files::read(root, &ids, shape)?);
    }
    Ok(project)
}

/// Parse the content of a project.yaml that did not come from a file on
/// disk, for example the one a forge answers without a clone. The same
/// silent migrations as [`read_project`] apply; `origin` only names where
/// the content came from in a parse error.
pub fn parse_project(
    content: &str,
    origin: &Path,
) -> Result<crate::model::project::Project, crate::error::JoyError> {
    parse_project_and_member_ids(content, origin).map(|(project, _)| project)
}

/// [`parse_project`], and the member ids project.yaml lists when the
/// members are kept in files of their own (JI-019D-46). The project then
/// comes back without members: reading the files is the caller's part,
/// because only a caller with a checkout has them.
/// The format of `.joy` this joy reads and writes, said in project.yaml
/// as `format`. A project without the field is format 1.
///
/// 1: the member map inside project.yaml (joy up to 0.22).
/// 2: one file per member under `.joy/members/`, project.yaml lists them
///    (JI-019D-46).
/// 3: a job's window ends at `until`, no longer at `deadline`
///    (JOY-02C9-70).
/// 4: a member file says its `type` and keeps the name its member goes
///    by as the one key under `identity` (JOY-02DB-09).
///
/// Raise it whenever a change makes a project unreadable for the joy
/// before, in any file under `.joy`, OR lets that joy read it wrong. An
/// older joy then meets the number before it meets the change, and says
/// one sentence instead of a parse error or a silent loss: 0.22 died on
/// "invalid type: sequence, expected a map" when a project shared on a
/// forge was brought over to member files by a newer joy (2026-10-09);
/// and the joy that read 2 showed a job without its `until` and dropped
/// the end at its next write of the job (JOY-02CA-EE). Nothing is read
/// before this number is checked.
///
/// This constant is the highest format this joy reads. What a
/// project.yaml SAYS is what the project's data needs, and no more: 2
/// once its members are in files, 3 from the first job that says
/// `until` (a job then, any item from 6), 4 once its member files say their type, 5 from the first job
/// that names its platform or carries a token, 6 from the first item
/// written without `updated`, which is every item since joy 0.25, and
/// from the first that says `from` or `until`. So a project is closed to
/// an older joy exactly when it holds something that joy would get
/// wrong, and not because a newer joy touched it.
pub const PROJECT_FORMAT: u32 = 6;

/// The format a project needs once its members are in files.
const FORMAT_MEMBER_FILES: u32 = 2;

/// The format a project needs once its member files say their type.
const FORMAT_MEMBER_IDENTITY: u32 = 4;

/// The format a project needs from the first item that says `from` or
/// `until` (JOY-02E9-C5). Before, only a job said `until`, inside its
/// window, and a project of that kind needed format 3.
pub const FORMAT_ITEM_FROM_UNTIL: u32 = 6;

/// The format a project needs from the first item file without `updated`
/// (JOY-02FF-73): a joy before 0.25 cannot read it and stopped on
/// "missing field `updated`" instead of naming the update. Every joy from
/// 0.25.0 on reads 6, so the number shuts out exactly those that fail.
pub const FORMAT_ITEM_UPDATED: u32 = 6;

/// The format a project needs from the first job that names the platform
/// it runs on or carries a token (JI-01A7-0F). A joy before would drop
/// both at its next write of the job and open a job without a token,
/// which no platform takes. Such a job exists only where the member
/// files say their type ([`crate::auth::platform::fits`]), so this
/// number is never said over files in the older shape.
pub const FORMAT_JOB_TOKEN: u32 = 5;

/// The `format` a project.yaml says, 1 when it says none.
fn format_of(value: &serde_yaml_ng::Value) -> u32 {
    value
        .get("format")
        .and_then(serde_yaml_ng::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(1)
}

/// Say `format` in a project.yaml, as its first key, so that whoever
/// opens the file reads it first too.
fn put_format_first(value: &mut serde_yaml_ng::Value, format: u32) {
    if let Some(map) = value.as_mapping_mut() {
        let rest = std::mem::take(map);
        map.insert("format".into(), serde_yaml_ng::Value::from(format));
        for (key, val) in rest {
            if key.as_str() != Some("format") {
                map.insert(key, val);
            }
        }
    }
}

/// Refuse where lifting the format would make the member files unreadable.
/// Member files without a type (a project of joy 0.23, format 2 or 3) are
/// read as such only below format 4, so a project in that shape cannot say
/// 6 until `joy update` has brought it over. `what` is the feature that
/// asks, as in [`crate::migrations::needs_an_update`]. The command line asks
/// for the update before it gets here (`migrations::needed_for`), so this
/// says only what needs it, as `auth::grants` does.
pub fn ensure_member_files_current(root: &Path, what: &str) -> Result<(), crate::error::JoyError> {
    let Ok(text) = std::fs::read_to_string(joy_dir(root).join(PROJECT_FILE)) else {
        return Ok(());
    };
    let Ok(value) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&text) else {
        return Ok(());
    };
    let in_files = matches!(
        value.get("members"),
        Some(serde_yaml_ng::Value::Sequence(_))
    );
    if in_files && format_of(&value) < FORMAT_MEMBER_IDENTITY {
        return Err(JoyError::Other(crate::migrations::needs_an_update(what)));
    }
    Ok(())
}

/// Lift the format project.yaml says to `needed`, when it says less, and
/// stage the file. Called BEFORE the write that needs it (an item that
/// says `from` or `until`, [`FORMAT_ITEM_FROM_UNTIL`]), so the number and what it stands
/// for land in the same commit and reach the forge together: there is no
/// moment at which an older joy finds the new field under the old number.
/// A project.yaml that already says enough is left alone.
pub fn raise_format(root: &Path, needed: u32) -> Result<(), crate::error::JoyError> {
    let project_path = joy_dir(root).join(PROJECT_FILE);
    // No project file: nothing to mark (a bare store in a test).
    let Ok(text) = std::fs::read_to_string(&project_path) else {
        return Ok(());
    };
    let mut value: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&text).map_err(|e| JoyError::YamlParse {
            path: project_path.clone(),
            source: e,
        })?;
    if format_of(&value) >= needed {
        return Ok(());
    }
    put_format_first(&mut value, needed);
    let yaml = serde_yaml_ng::to_string(&value)?;
    std::fs::write(&project_path, yaml).map_err(|e| JoyError::WriteFile {
        path: project_path.clone(),
        source: e,
    })?;
    crate::git_ops::auto_git_add(root, &[&format!("{JOY_DIR}/{PROJECT_FILE}")]);
    Ok(())
}

/// Whether the project says less than its item files need
/// ([`FORMAT_ITEM_UPDATED`]). Not asked of member files without a type
/// (joy 0.23): they are read as such only below format 4, so that project
/// keeps its number until a person has updated it.
pub fn item_format_missing(root: &Path) -> bool {
    std::fs::read_to_string(joy_dir(root).join(PROJECT_FILE))
        .ok()
        .and_then(|text| serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&text).ok())
        .is_some_and(|value| {
            let format = format_of(&value);
            let in_files = matches!(
                value.get("members"),
                Some(serde_yaml_ng::Value::Sequence(_))
            );
            format < FORMAT_ITEM_UPDATED && !(in_files && format < FORMAT_MEMBER_IDENTITY)
        })
}

fn parse_project_and_member_ids(
    content: &str,
    origin: &Path,
) -> Result<(crate::model::project::Project, Option<Vec<String>>), crate::error::JoyError> {
    use serde_yaml_ng::Value;

    let yaml_err = |e| JoyError::YamlParse {
        path: origin.to_path_buf(),
        source: e,
    };
    let mut value: Value = serde_yaml_ng::from_str(content).map_err(yaml_err)?;
    // Before anything is read: a project from a newer joy is not read
    // at all, it is named.
    let format = format_of(&value);
    if format > PROJECT_FORMAT {
        return Err(JoyError::NewerFormat {
            format,
            reads: PROJECT_FORMAT,
        });
    }
    // A list under `members` is the ids of the member files; a map is
    // the members themselves, as every older project has them.
    let listed: Option<Vec<String>> = match value.get("members") {
        Some(Value::Sequence(_)) => {
            let list = value
                .as_mapping_mut()
                .and_then(|map| map.remove("members"))
                .unwrap_or(Value::Null);
            Some(serde_yaml_ng::from_value(list).map_err(yaml_err)?)
        }
        _ => None,
    };
    // Migrations run implicitly and SILENTLY (JOY-0240-97): the person is
    // never sent to project.yaml — they are not supposed to see that file
    // at all. `joy update` persists the migrated form when it runs; until
    // then every read serves the migrated view without a word. The former
    // read-time warning also fired on fresh projects whose AI member
    // merely got its adapter pin backfilled, nagging about "legacy auth
    // field names" that never existed.
    let (value, _migrated) = crate::migrations::project_yaml::apply(value);
    let mut project: crate::model::project::Project =
        serde_yaml_ng::from_value(value).map_err(yaml_err)?;
    if listed.is_some() {
        project.set_member_layout(crate::model::project::MemberLayout::Files);
        project.set_member_file_shape(if format >= FORMAT_MEMBER_IDENTITY {
            crate::model::project::MemberFileShape::Identity
        } else {
            crate::model::project::MemberFileShape::Flat
        });
    }
    Ok((project, listed))
}

/// Load the full project metadata from project.yaml under the given
/// project root. Applies migrations via [`read_project`].
pub fn load_project(root: &Path) -> Result<crate::model::project::Project, crate::error::JoyError> {
    read_project(&joy_dir(root).join(PROJECT_FILE))
}

/// The top-level keys of project.yaml that [`Project`] models. What it
/// says about them is the whole truth: one it leaves out is gone from
/// the file. Every other top-level key (gates, defaults a newer joy
/// wrote) is carried over untouched.
///
/// [`Project`]: crate::model::project::Project
const MODELED_PROJECT_KEYS: &[&str] = &[
    "format",
    "name",
    "acronym",
    "description",
    "language",
    "forge",
    "privacy",
    "docs",
    "members",
    "crypt",
    "created",
];

/// Write the project back and stage what was written.
///
/// THE way a changed [`Project`](crate::model::project::Project) reaches
/// the disk: every caller hands over the root and the project, and where
/// the project lives under `.joy/` is this module's business alone. The
/// written paths are staged like every other joy write (`auto_git_add`,
/// which the `workflow.auto-git` setting governs).
pub fn save_project(
    root: &Path,
    project: &crate::model::project::Project,
) -> Result<(), crate::error::JoyError> {
    use serde_yaml_ng::Value;

    let project_path = joy_dir(root).join(PROJECT_FILE);
    let mut value = serde_yaml_ng::to_value(project)?;
    let in_files = project.member_layout() == crate::model::project::MemberLayout::Files;
    let existing: Option<Value> = std::fs::read_to_string(&project_path)
        .ok()
        .and_then(|text| serde_yaml_ng::from_str(&text).ok());
    // What the file says already stays said (a job with `until` lifted it
    // to 3, and saving the project must not take that back); member files
    // need 2, and 4 once they say their type. A project in format 1 says
    // nothing, as it always did.
    let said = existing.as_ref().map(format_of).unwrap_or(1);
    let shape = project.member_file_shape();
    let needed = match (in_files, shape) {
        (false, _) => said,
        (true, crate::model::project::MemberFileShape::Flat) => said.max(FORMAT_MEMBER_FILES),
        (true, crate::model::project::MemberFileShape::Identity) => {
            said.max(FORMAT_MEMBER_IDENTITY)
        }
    };
    if in_files {
        let ids = crate::member_files::write(root, project.member_map(), shape)?;
        if let Some(map) = value.as_mapping_mut() {
            map.remove("members");
            if !ids.is_empty() {
                map.insert("members".into(), serde_yaml_ng::to_value(ids)?);
            }
        }
    }
    if needed > 1 {
        put_format_first(&mut value, needed);
    }
    if let Some(map) = value.as_mapping_mut() {
        if let Some(Value::Mapping(existing)) = existing {
            for (key, val) in existing {
                let modeled = key
                    .as_str()
                    .is_some_and(|k| MODELED_PROJECT_KEYS.contains(&k));
                if !modeled && !map.contains_key(&key) {
                    map.insert(key, val);
                }
            }
        }
    }
    let yaml = serde_yaml_ng::to_string(&value)?;
    std::fs::write(&project_path, yaml).map_err(|e| JoyError::WriteFile {
        path: project_path.clone(),
        source: e,
    })?;
    let rel = format!("{JOY_DIR}/{PROJECT_FILE}");
    let members = format!("{JOY_DIR}/{}", crate::member_files::MEMBERS_DIR);
    if in_files {
        crate::git_ops::auto_git_add(root, &[&rel, &members]);
    } else {
        crate::git_ops::auto_git_add(root, &[&rel]);
    }
    Ok(())
}

/// Load interaction-level defaults by merging project.defaults.yaml with the
/// project.yaml interaction-level section.
pub fn load_interaction_level_defaults(
    root: &Path,
) -> crate::model::project::InteractionLevelDefaults {
    let defaults_path = project_defaults_path(root);
    let mut base = read_yaml_value(&defaults_path)
        .and_then(|v| v.get("interaction-level").cloned())
        .unwrap_or(serde_json::json!({}));

    // Overlay from project.yaml interaction-level section
    let project_path = joy_dir(root).join(PROJECT_FILE);
    if let Some(overlay) =
        read_yaml_value(&project_path).and_then(|v| v.get("interaction-level").cloned())
    {
        deep_merge(&mut base, &overlay);
    }

    serde_json::from_value(base).unwrap_or_default()
}

/// Load AI defaults (capabilities granted to AI members) from project.defaults.yaml,
/// with project.yaml ai-defaults overlay.
pub fn load_ai_defaults(root: &Path) -> crate::model::project::AiDefaults {
    // The defaults file is joy's own recommendation, written at `joy
    // init` and not committed. A checkout that never saw an init (a
    // clone, the platform's) has none, and gets the same recommendation
    // from the copy joy carries: an AI member registered there may do
    // what one registered at home may, create and assign included.
    let defaults_path = project_defaults_path(root);
    let mut base = read_yaml_value(&defaults_path)
        .or_else(|| serde_yaml_ng::from_str::<serde_json::Value>(EMBEDDED_PROJECT_DEFAULTS).ok())
        .and_then(|v| v.get("ai-defaults").cloned())
        .unwrap_or(serde_json::json!({}));

    let project_path = joy_dir(root).join(PROJECT_FILE);
    if let Some(overlay) =
        read_yaml_value(&project_path).and_then(|v| v.get("ai-defaults").cloned())
    {
        deep_merge(&mut base, &overlay);
    }

    serde_json::from_value(base).unwrap_or_default()
}

/// Load the project acronym from project.yaml.
pub fn load_acronym(root: &Path) -> Result<String, crate::error::JoyError> {
    let project = load_project(root)?;
    project.acronym.ok_or_else(|| {
        crate::error::JoyError::Other(
            "project acronym not set -- run: joy project --acronym <ACRONYM>".to_string(),
        )
    })
}

#[cfg(test)]
mod tests {
    /// A project from a joy newer than this one is named before it is
    /// read, in one sentence that says what to do.
    #[test]
    fn a_project_from_a_newer_joy_says_so_before_anything_is_read() {
        let newer = format!(
            "format: {}\nname: Later\nmembers:\n- m-aaaaaaaaaa\nsomething_new: [1, 2]\n",
            PROJECT_FORMAT + 1
        );
        let err = parse_project(&newer, std::path::Path::new("project.yaml")).unwrap_err();
        assert!(matches!(
            err,
            JoyError::NewerFormat { format, reads } if format == PROJECT_FORMAT + 1 && reads == PROJECT_FORMAT
        ));
        assert_eq!(
            err.to_string(),
            "this project needs a newer joy: install the update"
        );
        // the formats this joy knows read as ever
        let created = "created: 2026-10-10T00:00:00Z\n";
        for format in [
            FORMAT_MEMBER_FILES,
            FORMAT_ITEM_FROM_UNTIL,
            FORMAT_JOB_TOKEN,
        ] {
            parse_project(
                &format!("format: {format}\nname: Now\nmembers: []\n{created}"),
                std::path::Path::new("p"),
            )
            .unwrap();
        }
        parse_project(
            &format!("name: Before\n{created}"),
            std::path::Path::new("p"),
        )
        .unwrap();
    }

    /// A project kept in member files says its format, first thing in
    /// the file; one kept the old way says nothing, as it always did.
    #[test]
    fn a_project_in_member_files_says_its_format_first() {
        let dir = tempfile::tempdir().unwrap();
        crate::init::init(crate::init::InitOptions {
            root: dir.path().to_path_buf(),
            name: Some("Now".into()),
            acronym: Some("NW".into()),
            user: Some("founder@example.com".into()),
            language: None,
            host: crate::host::HostKind::Background,
            ask: None,
        })
        .unwrap();
        let text = std::fs::read_to_string(joy_dir(dir.path()).join(PROJECT_FILE)).unwrap();
        // what member files of format 4 need, and no more
        assert!(
            text.starts_with(&format!("format: {FORMAT_MEMBER_IDENTITY}\n")),
            "{text}"
        );
        assert_eq!(text.matches("format:").count(), 1);
        let again = load_project(dir.path()).unwrap();
        save_project(dir.path(), &again).unwrap();
        let text = std::fs::read_to_string(joy_dir(dir.path()).join(PROJECT_FILE)).unwrap();
        assert_eq!(text.matches("format:").count(), 1, "{text}");
    }

    fn a_project(root: &Path) {
        crate::init::init(crate::init::InitOptions {
            root: root.to_path_buf(),
            name: Some("Now".into()),
            acronym: Some("NW".into()),
            user: Some("founder@example.com".into()),
            language: None,
            host: crate::host::HostKind::Background,
            ask: None,
        })
        .unwrap();
    }

    fn said_in(root: &Path) -> u32 {
        let text = std::fs::read_to_string(joy_dir(root).join(PROJECT_FILE)).unwrap();
        assert_eq!(text.matches("format:").count(), 1, "{text}");
        format_of(&serde_yaml_ng::from_str(&text).unwrap())
    }

    /// The number a project says is what its data needs (JOY-02CA-EE,
    /// JOY-02E9-C5). An item that says `from` or `until` is read wrong by
    /// a joy before (the date is dropped at its next write), so writing
    /// one lifts the number to 6 in the same write, whatever the item's
    /// type. So does every other item: its file is without `updated`,
    /// which a joy before 0.25 cannot read (JOY-02FF-73). And once lifted
    /// the number stays, also when the project itself is saved.
    #[test]
    fn an_item_lifts_the_projects_format() {
        use crate::model::item::{ItemType, JobSpec};
        use crate::when::When;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        a_project(root);
        assert_eq!(said_in(root), FORMAT_MEMBER_IDENTITY);
        let job = |id: &str| {
            let mut job = crate::templates::render_item(&ItemType::Job, id, "A job").unwrap();
            job.job = Some(JobSpec {
                scope: vec!["NW-0001-AA".into()],
                budget: None,
                feedback: None,
                activity: Vec::new(),
                base_branch: None,
                result_branch: None,
                runs_on: None,
                token: None,
            });
            job
        };

        // the first item, a job or a task, without either date
        let task = crate::templates::render_item(&ItemType::Task, "NW-0002-AA", "A task").unwrap();
        crate::items::save_item(root, &task).unwrap();
        assert_eq!(said_in(root), FORMAT_ITEM_UPDATED);
        crate::items::save_item(root, &job("NW-JOB-0001-AA")).unwrap();

        // the first item that says `from`, a task as well as a job
        let mut starts = task.clone();
        starts.id = "NW-0003-AA".into();
        starts.from = Some(When::Date(
            chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        ));
        crate::items::save_item(root, &starts).unwrap();
        assert_eq!(said_in(root), FORMAT_ITEM_FROM_UNTIL);
        let text = std::fs::read_to_string(joy_dir(root).join(PROJECT_FILE)).unwrap();
        assert!(text.starts_with("format: 6\n"), "{text}");

        // saving the project does not take the number back, and the
        // project reads as before
        let project = load_project(root).unwrap();
        save_project(root, &project).unwrap();
        assert_eq!(said_in(root), FORMAT_ITEM_FROM_UNTIL);
        assert_eq!(load_project(root).unwrap().name, "Now");

        // a job that says `until` is just as well written
        let mut ends = job("NW-JOB-0004-AA");
        ends.until = Some(When::DateTime(chrono::Utc::now()));
        crate::items::save_item(root, &ends).unwrap();
        assert_eq!(said_in(root), FORMAT_ITEM_FROM_UNTIL);
    }

    /// Member files without a type are read as such below format 4, so a
    /// project of joy 0.23 cannot say 6 over them: the item is refused
    /// with the update sentence and the project is left as it was.
    #[test]
    fn a_project_not_yet_updated_does_not_take_from_and_until() {
        use crate::model::item::ItemType;
        use crate::when::When;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        a_project(root);
        let mut project = load_project(root).unwrap();
        project.set_member_file_shape(crate::model::project::MemberFileShape::Flat);
        let path = joy_dir(root).join(PROJECT_FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("format: 4\n", "format: 2\n")).unwrap();
        save_project(root, &project).unwrap();
        assert_eq!(said_in(root), FORMAT_MEMBER_FILES);

        let mut task =
            crate::templates::render_item(&ItemType::Task, "NW-0002-AA", "A task").unwrap();
        crate::items::save_item(root, &task).unwrap();
        task.until = Some(When::Date(
            chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        ));
        let err = crate::items::save_item(root, &task)
            .unwrap_err()
            .to_string();
        // what needs the update, and no more: the command line asks for it
        assert_eq!(
            err,
            "A start or an end on an item needs an update of this project."
        );
        assert_eq!(said_in(root), FORMAT_MEMBER_FILES);
        assert!(load_project(root).is_ok());
    }

    /// A project still kept the old way (members inside project.yaml)
    /// says the number too once an item says `from` or `until`, and keeps it when it
    /// is saved in that layout.
    #[test]
    fn a_project_kept_the_old_way_is_lifted_too() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(joy_dir(root)).unwrap();
        std::fs::write(
            joy_dir(root).join(PROJECT_FILE),
            "name: Before\nacronym: BF\ncreated: 2026-10-10T00:00:00Z\n",
        )
        .unwrap();
        raise_format(root, FORMAT_ITEM_FROM_UNTIL).unwrap();
        let text = std::fs::read_to_string(joy_dir(root).join(PROJECT_FILE)).unwrap();
        assert!(text.starts_with("format: 6\n"), "{text}");
        assert!(text.contains("name: Before"), "{text}");
        // a second lift changes nothing
        raise_format(root, FORMAT_ITEM_FROM_UNTIL).unwrap();
        assert_eq!(
            std::fs::read_to_string(joy_dir(root).join(PROJECT_FILE)).unwrap(),
            text
        );
        let project = load_project(root).unwrap();
        save_project(root, &project).unwrap();
        let text = std::fs::read_to_string(joy_dir(root).join(PROJECT_FILE)).unwrap();
        assert!(text.starts_with("format: 6\n"), "{text}");
    }

    use super::*;

    /// What the project says about its own keys is the whole truth, and
    /// what it does not model is left alone: a cleared description is
    /// gone from the file, a gate written by hand stays.
    #[test]
    fn save_project_drops_a_cleared_modeled_key_and_keeps_an_unmodeled_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(joy_dir(root)).unwrap();
        let mut project = crate::model::project::Project::new("Shop".into(), Some("SH".into()));
        project.description = Some("sells things".into());
        save_project(root, &project).unwrap();

        let path = joy_dir(root).join(PROJECT_FILE);
        let mut raw = std::fs::read_to_string(&path).unwrap();
        raw.push_str("status_rules:\n  review -> closed:\n    allow_ai: false\n");
        std::fs::write(&path, raw).unwrap();

        let mut reread = load_project(root).unwrap();
        assert_eq!(reread.description.as_deref(), Some("sells things"));
        reread.description = None;
        save_project(root, &reread).unwrap();

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(!written.contains("description"), "{written}");
        assert!(written.contains("review -> closed"), "{written}");
        assert_eq!(load_project(root).unwrap(), reread);
    }
    use crate::model::Config;
    use tempfile::tempdir;

    #[test]
    fn write_and_read_yaml_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.yaml");
        let config = Config::default();
        write_yaml(&path, &config).unwrap();
        let parsed: Config = read_yaml(&path).unwrap();
        assert_eq!(config, parsed);
    }

    #[test]
    fn a_project_parsed_from_content_matches_the_one_read_from_disk() {
        // The platform reads project.yaml from a forge without a clone; it
        // must get the migrated project a file read gives, legacy fields
        // included.
        let legacy = "name: Demo\nacronym: DMO\ncreated: 2026-01-01T00:00:00Z\nmembers:\n  alice@example.com:\n    capabilities: all\n    public_key: aa\n    salt: bb\n";
        let dir = tempdir().unwrap();
        let path = dir.path().join(PROJECT_FILE);
        std::fs::write(&path, legacy).unwrap();

        let parsed = parse_project(legacy, Path::new(".joy/project.yaml")).unwrap();
        assert_eq!(parsed, read_project(&path).unwrap());
        assert_eq!(parsed.name, "Demo");
        assert_eq!(parsed.acronym.as_deref(), Some("DMO"));
        assert!(parse_project("name: [", Path::new(".joy/project.yaml")).is_err());
    }

    #[test]
    fn write_yaml_preserve_keeps_unknown_top_level_fields() {
        // Guards the schema-evolution contract for project.yaml: a binary
        // whose `Project` struct does not model a top-level key (e.g. an
        // older joy rewriting a file that carries the newer `platform`
        // field, or any future addition) must not drop it on write.
        let dir = tempdir().unwrap();
        let path = dir.path().join("project.yaml");
        let project = crate::model::project::Project::new("test".into(), Some("TST".into()));
        write_yaml(&path, &project).unwrap();

        // Simulate a newer schema adding top-level fields this struct
        // does not know about.
        let mut content = std::fs::read_to_string(&path).unwrap();
        content
            .push_str("unknown_future_field: keep-me\nunknown_future_map:\n  verify_key: abc123\n");
        std::fs::write(&path, &content).unwrap();

        // A modeled-field rewrite must preserve both unknown keys.
        let mut reread: crate::model::project::Project = read_yaml(&path).unwrap();
        reread.description = Some("changed".into());
        write_yaml_preserve(&path, &reread).unwrap();

        let value: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            value.get("unknown_future_field").and_then(|v| v.as_str()),
            Some("keep-me")
        );
        assert_eq!(
            value
                .get("unknown_future_map")
                .and_then(|v| v.get("verify_key"))
                .and_then(|v| v.as_str()),
            Some("abc123")
        );
        assert_eq!(
            value.get("description").and_then(|v| v.as_str()),
            Some("changed")
        );
    }

    #[test]
    fn is_initialized_empty_dir() {
        let dir = tempdir().unwrap();
        assert!(!is_initialized(dir.path()));
    }

    #[test]
    fn is_initialized_with_defaults_file() {
        let dir = tempdir().unwrap();
        let joy = dir.path().join(JOY_DIR);
        std::fs::create_dir_all(&joy).unwrap();
        write_yaml(&joy.join(CONFIG_DEFAULTS_FILE), &Config::default()).unwrap();
        write_yaml(
            &joy.join(PROJECT_FILE),
            &crate::model::project::Project::new("test".into(), None),
        )
        .unwrap();
        assert!(is_initialized(dir.path()));
    }

    #[test]
    fn find_project_root_not_found() {
        let dir = tempdir().unwrap();
        assert!(find_project_root(dir.path()).is_none());
    }

    #[test]
    fn deep_merge_objects() {
        let mut base = serde_json::json!({"a": 1, "b": {"c": 2, "d": 3}});
        let overlay = serde_json::json!({"b": {"c": 99, "e": 4}, "f": 5});
        deep_merge(&mut base, &overlay);
        assert_eq!(
            base,
            serde_json::json!({"a": 1, "b": {"c": 99, "d": 3, "e": 4}, "f": 5})
        );
    }

    #[test]
    fn deep_merge_replaces_non_objects() {
        let mut base = serde_json::json!({"a": [1, 2]});
        let overlay = serde_json::json!({"a": [3]});
        deep_merge(&mut base, &overlay);
        assert_eq!(base, serde_json::json!({"a": [3]}));
    }

    #[test]
    fn read_yaml_value_returns_none_for_empty_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("empty.yaml");
        std::fs::write(&path, "").unwrap();
        assert!(read_yaml_value(&path).is_none());
    }

    #[test]
    fn read_yaml_value_returns_none_for_whitespace_only() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blank.yaml");
        std::fs::write(&path, "  \n\n").unwrap();
        assert!(read_yaml_value(&path).is_none());
    }

    // -----------------------------------------------------------------------
    // Loading the interaction-level defaults
    // -----------------------------------------------------------------------

    use crate::model::config::InteractionLevel;
    use crate::model::item::Capability;

    fn setup_project_dir(dir: &std::path::Path) {
        let joy = dir.join(JOY_DIR);
        std::fs::create_dir_all(&joy).unwrap();
        let project = crate::model::project::Project::new("test".into(), Some("TST".into()));
        write_yaml(&joy.join(PROJECT_FILE), &project).unwrap();
    }

    #[test]
    fn load_interaction_level_defaults_from_file() {
        let dir = tempdir().unwrap();
        setup_project_dir(dir.path());
        let defaults_content = r#"
interaction-level:
  default: proposing
  implement: confirmed
  test: autonomous
"#;
        std::fs::write(
            dir.path().join(JOY_DIR).join(PROJECT_DEFAULTS_FILE),
            defaults_content,
        )
        .unwrap();

        let defaults = load_interaction_level_defaults(dir.path());
        assert_eq!(defaults.default, InteractionLevel::Proposing);
        assert_eq!(
            defaults.capabilities[&Capability::Implement],
            InteractionLevel::Confirmed
        );
        assert_eq!(
            defaults.capabilities[&Capability::Test],
            InteractionLevel::Autonomous
        );
    }

    #[test]
    fn load_interaction_level_defaults_missing_file_returns_default() {
        let dir = tempdir().unwrap();
        setup_project_dir(dir.path());
        let defaults = load_interaction_level_defaults(dir.path());
        assert_eq!(defaults.default, InteractionLevel::Proposing);
        assert!(defaults.capabilities.is_empty());
    }

    #[test]
    fn load_interaction_level_defaults_project_yaml_overrides() {
        let dir = tempdir().unwrap();
        setup_project_dir(dir.path());

        let defaults_content = r#"
interaction-level:
  default: proposing
  implement: proposing
"#;
        std::fs::write(
            dir.path().join(JOY_DIR).join(PROJECT_DEFAULTS_FILE),
            defaults_content,
        )
        .unwrap();

        // project.yaml overrides implement to confirmed
        let project_content = r#"
name: test
acronym: TST
language: en
created: "2026-01-01T00:00:00+00:00"
members: {}
interaction-level:
  implement: confirmed
"#;
        std::fs::write(dir.path().join(JOY_DIR).join(PROJECT_FILE), project_content).unwrap();

        let defaults = load_interaction_level_defaults(dir.path());
        assert_eq!(
            defaults.capabilities[&Capability::Implement],
            InteractionLevel::Confirmed
        );
    }

    /// A checkout that never saw `joy init` (a clone, the platform's) has
    /// no defaults file; an AI member registered there gets joy's own
    /// recommendation all the same, create and assign included, so it
    /// can write an item or a comment like one registered at home.
    #[test]
    fn load_ai_defaults_without_a_file_is_joys_own_recommendation() {
        use crate::model::item::Capability;
        let dir = tempdir().unwrap();
        setup_project_dir(dir.path());
        let _ = std::fs::remove_file(dir.path().join(JOY_DIR).join(PROJECT_DEFAULTS_FILE));
        let defaults = load_ai_defaults(dir.path());
        for cap in [
            Capability::Implement,
            Capability::Review,
            Capability::Create,
            Capability::Assign,
        ] {
            assert!(defaults.capabilities.contains(&cap), "{cap}");
        }
        assert!(!defaults.capabilities.contains(&Capability::Manage));
        assert!(!defaults.capabilities.contains(&Capability::Delete));
    }

    #[test]
    fn load_ai_defaults_from_file() {
        let dir = tempdir().unwrap();
        setup_project_dir(dir.path());

        let defaults_content = r#"
ai-defaults:
  capabilities:
    - implement
    - review
    - plan
"#;
        std::fs::write(
            dir.path().join(JOY_DIR).join(PROJECT_DEFAULTS_FILE),
            defaults_content,
        )
        .unwrap();

        let defaults = load_ai_defaults(dir.path());
        assert_eq!(defaults.capabilities.len(), 3);
    }

    #[test]
    fn load_ai_defaults_project_override_replaces_capabilities() {
        let dir = tempdir().unwrap();
        setup_project_dir(dir.path());

        let defaults_content = r#"
ai-defaults:
  capabilities:
    - implement
    - review
    - plan
"#;
        std::fs::write(
            dir.path().join(JOY_DIR).join(PROJECT_DEFAULTS_FILE),
            defaults_content,
        )
        .unwrap();

        let project_content = r#"
name: test
acronym: TST
language: en
created: "2026-01-01T00:00:00+00:00"
members: {}
ai-defaults:
  capabilities:
    - implement
"#;
        std::fs::write(dir.path().join(JOY_DIR).join(PROJECT_FILE), project_content).unwrap();

        let defaults = load_ai_defaults(dir.path());
        assert_eq!(defaults.capabilities, vec![Capability::Implement]);
    }
}
