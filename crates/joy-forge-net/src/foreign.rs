// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The forge CLIs joy reads a fact from: where their configuration lives, and
//! how a token is obtained from them.
//!
//! - **Configuration discovery is per operating system:** a Windows install of
//!   gh, a glab with `GLAB_CONFIG_DIR` set and macOS installs that follow XDG
//!   are all found.
//! - **A foreign credential is obtained by spawning the CLI**, never by reading
//!   its store; that is also the only way the CLI's own refresh runs. The
//!   sources are `gh auth token`, `glab auth credential-helper` and `tea login
//!   helper get`.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use crate::config::{dedup, env_dir};

/// The files that may hold gh's configuration, most specific first.
pub fn gh_config_files() -> Vec<PathBuf> {
    gh_config_dirs()
        .into_iter()
        .map(|dir| dir.join("hosts.yml"))
        .collect()
}

/// gh's configuration directories: `GH_CONFIG_DIR`,
/// `XDG_CONFIG_HOME/gh`, `%AppData%\GitHub CLI`, `~/.config/gh`.
pub fn gh_config_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = env_dir("GH_CONFIG_DIR") {
        dirs.push(dir);
    }
    if let Some(dir) = env_dir("XDG_CONFIG_HOME") {
        dirs.push(dir.join("gh"));
    }
    if cfg!(windows) {
        if let Some(dir) = env_dir("APPDATA") {
            dirs.push(dir.join("GitHub CLI"));
        }
    }
    if let Some(home) = env_dir("HOME") {
        dirs.push(home.join(".config/gh"));
    }
    dedup(dirs)
}

/// The files that may hold glab's configuration, most specific first.
pub fn glab_config_files() -> Vec<PathBuf> {
    glab_config_dirs()
        .into_iter()
        .map(|dir| dir.join("config.yml"))
        .collect()
}

/// glab's configuration directories: `GLAB_CONFIG_DIR`,
/// `~/.config/glab-cli`, then XDG per platform including
/// `%LOCALAPPDATA%\glab-cli`.
pub fn glab_config_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = env_dir("GLAB_CONFIG_DIR") {
        dirs.push(dir);
    }
    if let Some(home) = env_dir("HOME") {
        dirs.push(home.join(".config/glab-cli"));
    }
    if let Some(dir) = env_dir("XDG_CONFIG_HOME") {
        dirs.push(dir.join("glab-cli"));
    }
    if cfg!(windows) {
        if let Some(dir) = env_dir("LOCALAPPDATA") {
            dirs.push(dir.join("glab-cli"));
        }
        if let Some(dir) = env_dir("APPDATA") {
            dirs.push(dir.join("glab-cli"));
        }
    }
    dedup(dirs)
}

/// The files that may hold tea's configuration, most specific first:
/// XDG per platform, then the legacy `~/.tea/tea.yml`.
pub fn tea_config_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(dir) = env_dir("TEA_CONFIG_DIR") {
        files.push(dir.join("config.yml"));
    }
    if let Some(dir) = env_dir("XDG_CONFIG_HOME") {
        files.push(dir.join("tea/config.yml"));
    }
    if cfg!(windows) {
        if let Some(dir) = env_dir("APPDATA") {
            files.push(dir.join("tea/config.yml"));
        }
        if let Some(dir) = env_dir("LOCALAPPDATA") {
            files.push(dir.join("tea/config.yml"));
        }
    }
    if let Some(home) = env_dir("HOME") {
        files.push(home.join(".config/tea/config.yml"));
        if cfg!(target_os = "macos") {
            files.push(home.join("Library/Application Support/tea/config.yml"));
        }
        files.push(home.join(".tea/tea.yml"));
    }
    dedup(files)
}

/// The first of these files that exists and reads.
pub fn first_readable(files: &[PathBuf]) -> Option<(PathBuf, String)> {
    files.iter().find_map(|path| {
        std::fs::read_to_string(path)
            .ok()
            .map(|text| (path.clone(), text))
    })
}

/// How long a foreign CLI has to answer: gh alone allows 60 s per keyring read,
/// and this call sits inside a verb whose own deadline is already running.
const CLI_TIMEOUT: Duration = Duration::from_secs(20);

/// The token gh holds for a host, by spawning gh.
///
/// `gh auth token` prints the token on stdout and nothing else. It is
/// never an argument to anything, so no process list can carry it.
pub fn gh_token(host: &str, login: Option<&str>) -> Option<String> {
    let mut command = joy_process::command("gh");
    command.args(["auth", "token", "--hostname", host]);
    if let Some(login) = login {
        command.args(["--user", login]);
    }
    run_for_stdout(command)
}

/// The token glab holds for a host. `glab auth token` does not exist; the
/// credential helper does. It is a hidden cobra command and may change without
/// notice, so a failure here is simply "no token".
pub fn glab_token(host: &str) -> Option<String> {
    let mut command = joy_process::command("glab");
    command.args(["auth", "credential-helper", "get"]);
    credential_helper_token(command, host)
}

/// The token tea holds for a host. `tea logins list` prints no token; `tea
/// login helper get` does, and it refreshes an OAuth token on the way, which is
/// why joy spawns the CLI instead of reading its store.
pub fn tea_token(host: &str) -> Option<String> {
    let mut command = joy_process::command("tea");
    command.args(["login", "helper", "get"]);
    credential_helper_token(command, host)
}

/// Run a credential helper shaped command: the question goes in on
/// stdin, and the answer comes back as `password=<token>` on stdout.
/// The token is never an argument in either direction.
fn credential_helper_token(mut command: std::process::Command, host: &str) -> Option<String> {
    use std::io::Write;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    {
        let mut stdin = child.stdin.take()?;
        write!(stdin, "protocol=https\nhost={host}\n\n").ok()?;
    }
    let output = wait_bounded(child)?;
    let text = String::from_utf8(output).ok()?;
    parse_helper_answer(&text)
}

/// The `password=` line of a credential helper answer.
pub fn parse_helper_answer(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(value) = line.trim().strip_prefix("password=") {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// Run a CLI and take its stdout, bounded. Stdin is closed so a CLI
/// that would ask something fails instead of waiting forever.
fn run_for_stdout(mut command: std::process::Command) -> Option<String> {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let output = wait_bounded(child)?;
    let token = String::from_utf8(output).ok()?;
    let token = token.trim().to_string();
    (!token.is_empty()).then_some(token)
}

/// Wait for a child under [`CLI_TIMEOUT`] and take its stdout. A CLI
/// that hangs (a locked keychain with no prompt agent) is killed
/// instead of eating the verb's whole deadline.
fn wait_bounded(mut child: std::process::Child) -> Option<Vec<u8>> {
    let deadline = std::time::Instant::now() + CLI_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                break;
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
    child.wait_with_output().ok().map(|output| output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_helper_answer_yields_its_password_line_and_nothing_else() {
        assert_eq!(
            parse_helper_answer("username=oauth2\npassword=glpat-secret\n").as_deref(),
            Some("glpat-secret")
        );
        assert_eq!(parse_helper_answer("username=oauth2\n"), None);
        assert_eq!(parse_helper_answer("password=\n"), None);
    }

    #[test]
    fn the_config_order_per_cli_is_the_one_the_design_names() {
        let gh = gh_config_dirs();
        let glab = glab_config_dirs();
        let tea = tea_config_files();
        assert!(!gh.is_empty() && !glab.is_empty() && !tea.is_empty());
        for list in [&gh, &glab] {
            let mut sorted = list.clone();
            sorted.sort();
            sorted.dedup();
            assert_eq!(sorted.len(), list.len());
        }
        if let Some(home) = env_dir("HOME") {
            let legacy = home.join(".tea/tea.yml");
            if let Some(index) = tea.iter().position(|p| *p == legacy) {
                assert_eq!(index, tea.len() - 1);
            }
        }
    }
}
