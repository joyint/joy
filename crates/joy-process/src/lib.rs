// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Every child process joy starts is built here.
//!
//! Windows only: a GUI process (`windows_subsystem = "windows"`) owns no
//! console, so every console child gets one with a WINDOW. A child gets
//! `CREATE_NO_WINDOW` exactly when THIS process has no console. Not always: an
//! inherited console is the person's terminal, and with the flag the child
//! would get an invisible one and break the pager, editor, `joy int` and
//! plugins with inherited stdio, and ssh passphrase prompts. A child started
//! with the flag owns a hidden console and lends it on, so its own children
//! (`gh`, `curl`) stay quiet.
//!
//! Whether a prompt may be asked belongs to the asking program; this crate only
//! reports [`headless`].
//!
//! A child never inherits [`SECRET_ENV`]. A caller that hands a session on
//! purpose sets it with `.env(..)`, which comes later and wins.
//!
//! Async callers:
//! `tokio::process::Command::from(joy_process::command("git-credential-manager"))`.

// The one crate that may build a Command directly; `clippy.toml` sends everyone
// else here.
#![allow(clippy::disallowed_methods)]

use std::ffi::OsStr;
use std::process::Command;

/// The variables no child inherits: the passphrase given to joy and the
/// delegation session credential (it carries private keys).
pub const SECRET_ENV: &[&str] = &["JOY_PASSPHRASE", "JOY_SESSION"];

/// A [`Command`] for `program`, prepared for this host, with [`SECRET_ENV`]
/// kept out of its environment.
///
/// The only entry point: `clippy.toml` disallows `Command::new` (std and tokio)
/// everywhere else.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    for name in SECRET_ENV {
        command.env_remove(name);
    }
    prepare(&mut command, host_has_console());
    command
}

/// Apply the spawn rules for a host with (or without) a console. Split from
/// [`command`] so tests can drive both branches.
#[cfg(windows)]
fn prepare(command: &mut Command, host_has_console: bool) {
    use std::os::windows::process::CommandExt;

    /// A console application run without a console window (`CREATE_NO_WINDOW`,
    /// winbase.h).
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if !host_has_console {
        command.creation_flags(CREATE_NO_WINDOW);
    }
}

#[cfg(not(windows))]
fn prepare(_command: &mut Command, _host_has_console: bool) {}

/// Whether this process has a console it can lend to a child.
///
/// `GetConsoleWindow` is null only without a console (a GUI binary). A hidden
/// window still counts (a child started with `CREATE_NO_WINDOW`, Windows
/// Terminal, VS Code), so the check is null, not visibility. Asked on every
/// spawn: a host may attach or free a console while running (`AttachConsole`).
#[cfg(windows)]
fn host_has_console() -> bool {
    use windows_sys::Win32::System::Console::GetConsoleWindow;

    !unsafe { GetConsoleWindow() }.is_null()
}

#[cfg(not(windows))]
fn host_has_console() -> bool {
    true
}

/// Whether nothing a child shows or asks can reach a person: on Windows a
/// process without a console. Unix answers false: a prompt without a
/// controlling terminal already fails there on its own (git and ssh give up
/// without a tty).
pub fn headless() -> bool {
    !host_has_console()
}

/// Where `program` resolves, or None when not installed; one answer on all
/// three platforms. Windows searches the PATHEXT extensions (`copilot.exe`,
/// npm's `copilot.cmd`) and skips an extensionless file, which Windows cannot
/// execute. The result is an ABSOLUTE path: given a bare name, Rust's spawn
/// appends only `.exe` and would miss `.cmd`.
pub fn resolve(program: impl AsRef<OsStr>) -> Option<std::path::PathBuf> {
    let program = std::path::Path::new(program.as_ref());
    // A name with a path in it is not a PATH lookup; take it as given.
    if program.components().count() > 1 {
        return candidates(program).into_iter().find(|p| is_executable(p));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| candidates(&dir.join(program)))
        .find(|candidate| is_executable(candidate))
}

/// The file names one program name may wear here, in the order Windows prefers.
/// On unix a program is its own name only.
#[cfg(windows)]
fn candidates(base: &std::path::Path) -> Vec<std::path::PathBuf> {
    let exts: Vec<String> = std::env::var_os("PATHEXT")
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
        .to_string_lossy()
        .split(';')
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .collect();
    let named = base
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|given| {
            exts.iter()
                .any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(given))
        });
    if named {
        return vec![base.to_path_buf()];
    }
    exts.iter()
        .map(|ext| {
            let mut name = base.as_os_str().to_os_string();
            name.push(ext);
            std::path::PathBuf::from(name)
        })
        .collect()
}

#[cfg(not(windows))]
fn candidates(base: &std::path::Path) -> Vec<std::path::PathBuf> {
    vec![base.to_path_buf()]
}

/// A file somebody could start. Unix asks for the execute bit; Windows has
/// none, the extension carries that meaning.
#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_survives_the_preparation() {
        let command = command("git");
        assert_eq!(command.get_program(), "git");
    }

    #[test]
    fn neither_branch_touches_the_environment() {
        for host_has_console in [true, false] {
            let mut command = Command::new("git");
            prepare(&mut command, host_has_console);
            assert_eq!(command.get_envs().count(), 0);
            assert_eq!(command.get_args().count(), 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_child_inherits_no_secret_but_one_handed_over() {
        // nextest runs every test in a process of its own
        std::env::set_var("JOY_PASSPHRASE", "seven nations army");
        std::env::set_var("JOY_SESSION", "joy_s_of-the-parent");
        let seen = |command: &mut Command| {
            let out = command.arg("-c").arg("env").output().expect("sh runs");
            String::from_utf8(out.stdout).unwrap()
        };
        let plain = seen(&mut command("sh"));
        assert!(!plain.contains("JOY_PASSPHRASE"), "{plain}");
        assert!(!plain.contains("JOY_SESSION"), "{plain}");
        let handed = seen(command("sh").env("JOY_SESSION", "joy_s_for-the-agent"));
        assert!(
            handed.contains("JOY_SESSION=joy_s_for-the-agent"),
            "{handed}"
        );
        assert!(!handed.contains("JOY_PASSPHRASE"), "{handed}");
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_is_never_headless() {
        assert!(!headless());
    }

    #[test]
    fn a_program_on_the_path_resolves_absolutely() {
        let found = resolve("cargo").expect("cargo is on the PATH of a machine building joy");
        assert!(found.is_absolute(), "{found:?} is not absolute");
        assert!(found.is_file(), "{found:?} is not a file");
        assert_eq!(
            resolve("joy-definitely-not-installed-anywhere"),
            None,
            "a name nobody installed must not resolve"
        );
    }

    #[test]
    fn a_path_is_taken_as_given() {
        let cargo = resolve("cargo").expect("cargo");
        assert_eq!(resolve(&cargo).as_ref(), Some(&cargo));
        assert_eq!(
            resolve(std::env::temp_dir()),
            None,
            "a directory is not a program"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_wants_the_execute_bit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("joy-resolve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let plain = dir.join("not-a-program");
        std::fs::write(&plain, "#!/bin/sh\n").expect("write");
        assert_eq!(resolve(&plain), None, "a readable file is not a program");

        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert_eq!(resolve(&plain).as_ref(), Some(&plain));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Windows candidates are the PATHEXT ones, never the bare name: an
    /// extensionless file cannot be executed there, and npm leaves its unix
    /// shell script beside the `.cmd`.
    #[cfg(windows)]
    #[test]
    fn windows_looks_for_the_pathext_names() {
        let names = candidates(std::path::Path::new(r"C:\tools\copilot"));
        assert!(
            names
                .iter()
                .any(|p| p.ends_with("copilot.CMD") || p.ends_with("copilot.cmd")),
            "npm shims must be candidates: {names:?}"
        );
        assert!(
            !names.iter().any(|p| p.extension().is_none()),
            "the bare name cannot run on Windows: {names:?}"
        );
        assert_eq!(
            candidates(std::path::Path::new(r"C:\tools\gh.exe")),
            vec![std::path::PathBuf::from(r"C:\tools\gh.exe")]
        );
    }

    /// A host without a console must not give its child a console WINDOW. The
    /// child is this test binary re-run with the probe selected. The no-flag
    /// branch is not spawned: its result depends on where the test runs.
    #[cfg(windows)]
    #[test]
    fn a_console_less_host_spawns_a_windowless_child() {
        let mut child = Command::new(std::env::current_exe().expect("test binary path"));
        child
            .args([
                "tests::console_probe",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env(PROBE, "1");
        prepare(&mut child, false);
        let output = child.output().expect("run the probe");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let answer = stdout
            .lines()
            .find_map(|line| line.strip_prefix(ANSWER))
            .unwrap_or_else(|| panic!("no probe answer in:\n{stdout}"));
        assert_eq!(answer, "hidden");
    }

    #[cfg(windows)]
    const PROBE: &str = "JOY_PROCESS_CONSOLE_PROBE";
    #[cfg(windows)]
    const ANSWER: &str = "console=";

    /// The child half of the test above, not a test of its own: ignored so a
    /// plain `cargo test` does not count it, it speaks only when the parent
    /// asked.
    #[cfg(windows)]
    #[test]
    #[ignore = "the child half of a_console_less_host_spawns_a_windowless_child"]
    fn console_probe() {
        use windows_sys::Win32::System::Console::GetConsoleWindow;
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;

        if std::env::var_os(PROBE).is_none() {
            return;
        }
        let window = unsafe { GetConsoleWindow() };
        let visible = !window.is_null() && unsafe { IsWindowVisible(window) } != 0;
        println!("{ANSWER}{}", if visible { "visible" } else { "hidden" });
    }
}
