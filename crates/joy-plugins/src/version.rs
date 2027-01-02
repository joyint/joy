// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Whether a module's interfaces and this joy's fit together.

use std::collections::BTreeMap;

use wasmparser::{Parser, Payload};

/// What this joy offers, and what it asks. Several versions of one interface
/// stand next to each other.
const OFFERED: &[&str] = &[
    "joy:types/types@1.0.0",
    "joy:context/context@1.0.0",
    "joy:project/project@1.0.0",
    "joy:config/config@1.0.0",
    "joy:storage/storage@1.0.0",
    "joy:secrets/secrets@1.0.0",
    "joy:ui/ui@1.0.0",
    "joy:exec/exec@1.0.0",
];
const PLUGIN: &str = "joy:plugin/plugin@1.0.0";
const REMOTE: &str = "joy:remote/remote@1.0.0";
const REPOSITORIES: &str = "joy:repositories/repositories@1.0.0";
const WAKE: &str = "joy:wake/wake@1.0.0";
const STATE: &str = "joy:state/state@1.0.0";

/// The WASI release this joy offers; older ones of the same kind fit too.
const WASI: (u64, u64, u64) = (0, 2, 12);
const WASI_PACKAGES: &[&str] = &[
    "wasi:cli",
    "wasi:clocks",
    "wasi:filesystem",
    "wasi:http",
    "wasi:io",
    "wasi:random",
    "wasi:sockets",
];

/// Why a module is not loaded, and what has to be updated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Mismatch {
    #[error("this plugin needs a newer joy; update joy")]
    JoyTooOld,
    #[error("this plugin was made for an older joy; update the plugin")]
    PluginTooOld,
    #[error("this file is no joy plugin")]
    NoPlugin,
}

/// The parts a module implements besides the one every plugin has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Parts {
    pub remote: bool,
    pub repositories: bool,
    pub wake: bool,
    pub state: bool,
}

type Version = (u64, u64, u64);

fn split(name: &str) -> Option<(&str, Version)> {
    let (name, version) = name.split_once('@')?;
    let number = version.split(['-', '+']).next()?;
    let mut numbers = number.split('.').map(|n| n.parse().ok());
    let version = (numbers.next()??, numbers.next()??, numbers.next()??);
    Some((name, version))
}

/// What may change without breaking anybody: the minor and the patch number, or
/// below 1.0 the patch number alone.
fn line((major, minor, _): Version) -> (u64, u64) {
    match major {
        0 => (0, minor),
        _ => (major, 0),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    Yes,
    JoyTooOld,
    PluginTooOld,
}

/// `known` holds every version joy has of the interface asked for.
fn fit(wanted: Version, known: &[Version]) -> Fit {
    match known.iter().find(|have| line(**have) == line(wanted)) {
        Some(have) if *have >= wanted => Fit::Yes,
        Some(_) => Fit::JoyTooOld,
        None if known.iter().all(|have| line(*have) < line(wanted)) => Fit::JoyTooOld,
        None => Fit::PluginTooOld,
    }
}

fn versions<'a>(known: impl IntoIterator<Item = &'a str>, name: &str) -> Vec<Version> {
    known
        .into_iter()
        .filter_map(split)
        .filter(|(known, _)| *known == name)
        .map(|(_, version)| version)
        .collect()
}

fn import_fits(import: &str) -> Fit {
    let Some((name, version)) = split(import) else {
        return Fit::JoyTooOld;
    };
    let package = name.split('/').next().unwrap_or_default();
    if WASI_PACKAGES.contains(&package) {
        return fit(version, &[WASI]);
    }
    fit(version, &versions(OFFERED.iter().copied(), name))
}

/// The same for a module's bytes, which are neither translated nor started.
pub fn parts_of(module: &[u8]) -> Result<Parts, Mismatch> {
    let (imports, exports) = interfaces(module).ok_or(Mismatch::NoPlugin)?;
    check(
        imports.iter().map(String::as_str),
        exports.iter().map(String::as_str),
    )
}

/// The names a component imports and exports, `None` for any other file.
pub(crate) fn interfaces(module: &[u8]) -> Option<(Vec<String>, Vec<String>)> {
    if !Parser::is_component(module) {
        return None;
    }
    let (mut imports, mut exports) = (Vec::new(), Vec::new());
    let mut inside = 0;
    for payload in Parser::new(0).parse_all(module) {
        match payload.ok()? {
            Payload::ModuleSection { .. } | Payload::ComponentSection { .. } => inside += 1,
            Payload::End(_) if inside > 0 => inside -= 1,
            Payload::ComponentImportSection(section) if inside == 0 => {
                for import in section {
                    imports.push(import.ok()?.name.name.to_string());
                }
            }
            Payload::ComponentExportSection(section) if inside == 0 => {
                for export in section {
                    exports.push(export.ok()?.name.name.to_string());
                }
            }
            _ => {}
        }
    }
    Some((imports, exports))
}

/// Answers the parts joy can ask, from the names a module imports and exports.
/// A part joy does not know is left alone.
pub fn check<'a>(
    imports: impl IntoIterator<Item = &'a str>,
    exports: impl IntoIterator<Item = &'a str>,
) -> Result<Parts, Mismatch> {
    let mut exported: BTreeMap<&str, Vec<Version>> = BTreeMap::new();
    for (name, version) in exports.into_iter().filter_map(split) {
        exported.entry(name).or_default().push(version);
    }
    if !exported.contains_key("joy:plugin/plugin") {
        return Err(Mismatch::NoPlugin);
    }
    let mut plugin_too_old = false;
    for import in imports {
        match import_fits(import) {
            Fit::Yes => {}
            Fit::JoyTooOld => return Err(Mismatch::JoyTooOld),
            Fit::PluginTooOld => plugin_too_old = true,
        }
    }
    let mut asked = |interface: &str| -> Result<bool, Mismatch> {
        let Some((name, have)) = split(interface) else {
            return Ok(false);
        };
        let Some(offered) = exported.get(name) else {
            return Ok(false);
        };
        let fits: Vec<Fit> = offered.iter().map(|wanted| fit(*wanted, &[have])).collect();
        if fits.contains(&Fit::Yes) {
            return Ok(true);
        }
        if fits.contains(&Fit::JoyTooOld) {
            return Err(Mismatch::JoyTooOld);
        }
        plugin_too_old = true;
        Ok(false)
    };
    asked(PLUGIN)?;
    let parts = Parts {
        remote: asked(REMOTE)?,
        repositories: asked(REPOSITORIES)?,
        wake: asked(WAKE)?,
        state: asked(STATE)?,
    };
    if plugin_too_old {
        return Err(Mismatch::PluginTooOld);
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTTP: &str = "wasi:http/outgoing-handler@0.2.0";

    #[test]
    fn a_plugin_of_this_version_loads_and_its_parts_are_seen() {
        let imports = OFFERED.iter().copied().chain([HTTP]);
        assert_eq!(
            check(imports, [PLUGIN, WAKE, "example:own/extra@3.0.0"]),
            Ok(Parts {
                wake: true,
                ..Parts::default()
            })
        );
    }

    #[test]
    fn a_newer_interface_asks_for_a_newer_joy() {
        for import in [
            "joy:project/project@2.0.0",
            "joy:project/project@1.1.0",
            "joy:calendar/calendar@1.0.0",
            "wasi:http/handler@0.3.0",
            "wasi:keyvalue/store@0.2.0",
        ] {
            assert_eq!(
                check([import], [PLUGIN]),
                Err(Mismatch::JoyTooOld),
                "{import}"
            );
        }
        assert_eq!(
            check([], ["joy:plugin/plugin@2.0.0"]),
            Err(Mismatch::JoyTooOld)
        );
    }

    #[test]
    fn an_interface_joy_gave_up_asks_for_a_newer_plugin() {
        assert_eq!(
            check(["joy:project/project@0.9.0"], [PLUGIN]),
            Err(Mismatch::PluginTooOld)
        );
        assert_eq!(
            check([], ["joy:plugin/plugin@0.9.0"]),
            Err(Mismatch::PluginTooOld)
        );
    }

    #[test]
    fn one_fitting_version_among_several_is_enough() {
        assert_eq!(
            check([], [PLUGIN, "joy:wake/wake@2.0.0", WAKE]).map(|parts| parts.wake),
            Ok(true)
        );
    }

    #[test]
    fn a_module_without_the_plugin_interface_is_no_plugin() {
        assert_eq!(check([HTTP], []), Err(Mismatch::NoPlugin));
        assert_eq!(check([], ["wasi:cli/run@0.2.0"]), Err(Mismatch::NoPlugin));
    }
}
