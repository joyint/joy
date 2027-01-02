// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Plugins a package manager put on this machine, and its command for them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageTask {
    Remove,
    Update,
}

/// The command a person types to remove or update the plugin whose file this
/// is; `None` for a file no package manager knows.
pub fn package_command(file: &Path, id: &str, task: PackageTask) -> Option<String> {
    if cfg!(windows) {
        let verb = match task {
            PackageTask::Remove => "uninstall",
            PackageTask::Update => "upgrade",
        };
        return Some(format!("winget {verb} joyint.{id}"));
    }
    static OWNERS: LazyLock<Mutex<HashMap<PathBuf, Option<Owner>>>> = LazyLock::new(Mutex::default);
    let real = std::fs::canonicalize(file).ok()?;
    let known = OWNERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&real)
        .cloned();
    let owner = known.unwrap_or_else(|| {
        let owner = Owner::of(&real);
        OWNERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(real, owner.clone());
        owner
    })?;
    let verb = match task {
        PackageTask::Remove => owner.remove,
        PackageTask::Update => owner.update,
    };
    Some(format!("{verb} {}", owner.package))
}

/// The package a file belongs to, and its manager's two commands.
#[derive(Clone)]
struct Owner {
    remove: &'static str,
    update: &'static str,
    package: String,
}

impl Owner {
    fn of(file: &Path) -> Option<Owner> {
        let owner = |remove, update, package: &str| Owner {
            remove,
            update,
            package: package.to_string(),
        };
        if let Some(formula) = homebrew_formula(file) {
            return Some(owner("brew uninstall", "brew upgrade", &formula));
        }
        let path = file.to_str()?;
        if let Some(out) = asked("pacman", &["-Qqo", path]) {
            return Some(owner("sudo pacman -R", "sudo pacman -Syu", &out));
        }
        if let Some(out) = asked("dpkg", &["-S", path]) {
            let package = out.split(':').next()?;
            let update = "sudo apt install --only-upgrade";
            return Some(owner("sudo apt remove", update, package));
        }
        let out = asked("rpm", &["-qf", "--qf", "%{NAME}", path])?;
        Some(owner("sudo dnf remove", "sudo dnf upgrade", &out))
    }
}

/// The formula a file in Homebrew's Cellar belongs to.
fn homebrew_formula(file: &Path) -> Option<String> {
    let mut parts = file.iter().skip_while(|part| *part != "Cellar");
    parts.next()?;
    Some(parts.next()?.to_str()?.to_string())
}

/// What a package manager answers, `None` where it is not here or does not know
/// the file.
fn asked(program: &str, args: &[&str]) -> Option<String> {
    let program = joy_process::resolve(program)?;
    let out = joy_process::command(program).args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let line = text.lines().next()?.trim().to_string();
    (out.status.success() && !line.is_empty()).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_in_the_cellar_names_its_formula() {
        let file = Path::new("/opt/homebrew/Cellar/joy-bi/1.0.0/lib/joy/plugins/bi/bi.wasm");
        assert_eq!(homebrew_formula(file).as_deref(), Some("joy-bi"));
        assert_eq!(
            homebrew_formula(Path::new("/usr/lib/joy/plugins/bi/bi.wasm")),
            None
        );
    }
}
