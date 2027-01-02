// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a joy test never inherits from the person's shell and session.
//!
//! No variable whose name starts with `JOY_` (a prefix, so later variables are
//! covered) and none of [`GIT_IDENTITY`]; a case sets what it wants itself
//! afterwards.
//!
//! Credential store: every call goes through `joy_core::keychain`, built on
//! keyring's default credential builder. The sweep replaces that builder in
//! this process with [`NoStore`], which answers every call as unavailable, so
//! callers take their fallback (a plugin sign-in its 0600 file). The product has
//! no switch for it. A process a test starts meets the real store: on Linux it
//! is given a session bus nobody answers on and no way to the kernel's keys
//! ([`key_store`]).
//!
//! Forge CLIs: joy asks `gh`, `glab` and `tea` for their token. Stand-ins sit
//! first on PATH ([`forge_cli_dir`]), signed in nowhere; a case needing a `gh`
//! that answers puts its own before them. The variables those CLIs take a token
//! or config directory from ([`FORGE_CLI`]) are not inherited. Unix only.
//!
//! Ports: a case needing an address nobody answers at must not free a port,
//! because under nextest it goes to another case's fake forge; [`ClosedPort`]
//! keeps it bound and never listening.
//!
//! The home directory is NOT removed: a case reading `~/.config/gh/hosts.yml`
//! or `~/.gitconfig` brings its own HOME.
//!
//! Two entries:
//! - [`isolate!`] once in the root of every test binary (each file directly
//!   under `tests`, and under `#[cfg(test)]` every crate root: `lib.rs`,
//!   `main.rs`, `src/bin/*.rs`); it sweeps the process at load, before the
//!   first case.
//! - [`command`] for every process a test starts.
//!
//! The rule is per binary, since which case reaches the outside cannot be read
//! off its source. Left out: this crate and joy-process. `just guard-test-env`
//! holds both halves.

pub mod key_store;

use std::ffi::{OsStr, OsString};
use std::process::Command;

pub const JOY_PREFIX: &str = "JOY_";

/// The variables git, and joy with it, take a person's address from when no
/// config names one.
pub const GIT_IDENTITY: [&str; 3] = ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL", "EMAIL"];

/// The variables a forge CLI, and joy with it, takes a token or its config
/// directory from.
pub const FORGE_CLI: [&str; 9] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITLAB_TOKEN",
    "GITEA_TOKEN",
    "GH_CONFIG_DIR",
    "GLAB_CONFIG_DIR",
    "TEA_CONFIG_DIR",
];

/// The directory of the forge CLI stand-ins written by this crate's build
/// script: `gh`, `glab` and `tea`, signed in nowhere.
pub fn forge_cli_dir() -> &'static std::path::Path {
    std::path::Path::new(env!("JOY_TEST_ENV_FORGE_CLIS"))
}

/// PATH with the forge CLI stand-ins before everything the person has.
fn path_without_the_persons_forge_clis() -> OsString {
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let stand_ins = forge_cli_dir().to_path_buf();
    let rest = std::env::split_paths(&inherited).filter(|dir| *dir != stand_ins);
    std::env::join_paths(std::iter::once(stand_ins.clone()).chain(rest)).unwrap_or(inherited)
}

/// A credential store that answers every call as unavailable: a machine without
/// one. [`isolate!`] installs it as keyring's default builder.
#[derive(Debug, Default)]
pub struct NoStore;

#[derive(Debug)]
struct NoCredential;

impl keyring::credential::CredentialApi for NoCredential {
    fn set_secret(&self, _: &[u8]) -> keyring::Result<()> {
        Err(NoStore::unavailable())
    }

    fn get_secret(&self) -> keyring::Result<Vec<u8>> {
        Err(NoStore::unavailable())
    }

    fn delete_credential(&self) -> keyring::Result<()> {
        Err(NoStore::unavailable())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl NoStore {
    fn unavailable() -> keyring::Error {
        keyring::Error::NoStorageAccess("no credential store in a test binary".into())
    }
}

impl keyring::credential::CredentialBuilderApi for NoStore {
    fn build(
        &self,
        _: Option<&str>,
        _: &str,
        _: &str,
    ) -> keyring::Result<Box<keyring::credential::Credential>> {
        Ok(Box::new(NoCredential))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The session bus address a process a test starts is given: a path that cannot
/// exist, so no Secret Service answers and the real product meets a Linux
/// machine without a credential store. The variable means nothing elsewhere.
pub const NO_SESSION_BUS: &str = "unix:path=/dev/null/no-session-bus";

/// Windows reads a variable whatever the case of its name, so there
/// `Joy_Session` is `JOY_SESSION` and is compared that way.
pub fn is_inherited_state(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let name = if cfg!(windows) {
        name.to_ascii_uppercase()
    } else {
        name.to_string()
    };
    name.starts_with(JOY_PREFIX)
        || GIT_IDENTITY.contains(&name.as_str())
        || FORGE_CLI.contains(&name.as_str())
}

pub fn inherited_state() -> Vec<OsString> {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| is_inherited_state(name))
        .collect()
}

/// A [`Command`] for `program` with none of the person's joy state:
/// [`joy_process::command`] minus every variable of [`inherited_state`],
/// stand-ins first on PATH, [`NO_SESSION_BUS`] as session bus. A case sets what
/// it wants on the returned command.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = joy_process::command(program);
    for name in inherited_state() {
        command.env_remove(name);
    }
    command.env("PATH", path_without_the_persons_forge_clis());
    command.env("DBUS_SESSION_BUS_ADDRESS", NO_SESSION_BUS);
    command
}

/// Sweep THIS process: remove the person's joy state, replace the credential
/// store with [`NoStore`], put the forge CLI stand-ins first on PATH and close
/// the kernel's keys.
fn sweep() {
    for name in inherited_state() {
        std::env::remove_var(name);
    }
    keyring::set_default_credential_builder(Box::new(NoStore));
    std::env::set_var("PATH", path_without_the_persons_forge_clis());
    if let Err(error) = key_store::close() {
        eprintln!("the kernel's keys stay in reach of this test: {error}");
        std::process::abort();
    }
}

/// [`sweep`], once per process. [`isolate!`] runs it when the test binary
/// loads. Once, because the environment is process wide and the cases run side
/// by side: a second sweep would take away what a case has set.
pub fn scrub_process() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(sweep);
}

/// Sweep when the test binary LOADS, before its first case: [`scrub_process`]
/// from a function the loader calls ahead of `main` (a pointer in `.init_array`
/// on ELF, `__mod_init_func` on Mach-O, `.CRT$XCU` on Windows). Rust has no
/// such hook; at that point the process has one thread, so moving the
/// environment races with nothing.
#[macro_export]
macro_rules! isolate {
    () => {
        #[used]
        #[cfg_attr(all(unix, not(target_vendor = "apple")), link_section = ".init_array")]
        #[cfg_attr(target_vendor = "apple", link_section = "__DATA,__mod_init_func")]
        #[cfg_attr(windows, link_section = ".CRT$XCU")]
        static JOY_TEST_ENV_ISOLATE: extern "C" fn() = {
            extern "C" fn isolate() {
                $crate::scrub_process();
            }
            isolate
        };
    };
}

/// Everything joy keeps about the project at `root` and its members, as one
/// text: project.yaml and the member files under `.joy/members`.
pub fn project_text(root: &std::path::Path) -> String {
    let joy = root.join(".joy");
    let mut text = std::fs::read_to_string(joy.join("project.yaml")).unwrap_or_default();
    let mut files: Vec<_> = std::fs::read_dir(joy.join("members"))
        .map(|dir| dir.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    files.sort();
    for file in files {
        text.push_str(&std::fs::read_to_string(file).unwrap_or_default());
    }
    text
}

/// A loopback address that refuses every connection and that no other socket is
/// given while this value lives: bound and never listening, so a connect is
/// reset at once.
///
/// macOS drops such a connection without an answer, so there the port is one
/// nobody holds, below the range the system hands out (49152 and up).
pub struct ClosedPort {
    _socket: Option<socket2::Socket>,
    addr: std::net::SocketAddr,
}

impl ClosedPort {
    #[cfg(target_os = "macos")]
    pub fn new() -> ClosedPort {
        let first = 20000 + (std::process::id() % 20000) as u16;
        let addr = (first..49152)
            .map(|port| std::net::SocketAddr::from(([127, 0, 0, 1], port)))
            .find(|addr| std::net::TcpListener::bind(addr).is_ok())
            .expect("a free port below the ephemeral range");
        ClosedPort {
            _socket: None,
            addr,
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn new() -> ClosedPort {
        use socket2::{Domain, Protocol, Socket, Type};
        let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))
            .expect("a TCP socket for the closed port");
        let any = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
        socket.bind(&any.into()).expect("bind the closed port");
        let addr = socket
            .local_addr()
            .expect("the closed port's address")
            .as_socket()
            .expect("an IP address");
        ClosedPort {
            _socket: Some(socket),
            addr,
        }
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn base(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Default for ClosedPort {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_port_refuses_a_connection() {
        let closed = ClosedPort::new();
        let error = std::net::TcpStream::connect(("127.0.0.1", closed.port()))
            .expect_err("nobody listens on a closed port");
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::ConnectionRefused,
            "{error}"
        );
        assert_eq!(closed.base(), format!("http://127.0.0.1:{}", closed.port()));
    }

    #[test]
    fn a_closed_port_is_given_to_no_other_listener() {
        let closed = ClosedPort::new();
        #[cfg(not(target_os = "macos"))]
        assert!(std::net::TcpListener::bind(("127.0.0.1", closed.port())).is_err());
        for _ in 0..20_000 {
            let other = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
            assert_ne!(other.local_addr().unwrap().port(), closed.port());
        }
    }

    #[test]
    fn the_rule_names_joys_own_variables_and_the_git_identity() {
        for name in [
            "JOY_SESSION",
            "JOY_USER",
            "JOY_PASSPHRASE",
            "JOY_A_VARIABLE_OF_TOMORROW",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_EMAIL",
            "EMAIL",
            "GH_TOKEN",
            "GITLAB_TOKEN",
            "GH_CONFIG_DIR",
        ] {
            assert!(is_inherited_state(OsStr::new(name)), "{name}");
        }
        for name in ["HOME", "PATH", "GIT_CONFIG_NOSYSTEM", "ENJOY_THIS"] {
            assert!(!is_inherited_state(OsStr::new(name)), "{name}");
        }
        assert_eq!(is_inherited_state(OsStr::new("joy_session")), cfg!(windows));
    }

    #[cfg(unix)]
    #[test]
    fn the_forge_cli_stand_ins_are_installed_and_signed_in_nowhere() {
        for name in ["gh", "glab", "tea"] {
            let status = joy_process::command(forge_cli_dir().join(name))
                .args(["auth", "token"])
                .status()
                .unwrap_or_else(|e| panic!("{name} runs: {e}"));
            assert!(!status.success(), "{name} hands out no token");
        }
    }

    /// ONE case for everything that moves the environment of this process,
    /// which is process wide: a second case beside it would read what this one
    /// set.
    #[test]
    fn a_command_and_the_process_lose_what_the_shell_carried() {
        std::env::set_var("JOY_SESSION", "joy_s_of-the-developer");
        std::env::set_var("JOY_USER", "developer@example.com");
        std::env::set_var("GIT_AUTHOR_EMAIL", "developer@example.com");

        let mut command = command("joy");
        let removed = |command: &Command, name: &str| {
            command
                .get_envs()
                .any(|(key, value)| key == OsStr::new(name) && value.is_none())
        };
        for name in ["JOY_SESSION", "JOY_USER", "GIT_AUTHOR_EMAIL"] {
            assert!(removed(&command, name), "{name} is removed");
        }

        let path = command
            .get_envs()
            .find_map(|(key, value)| (key == OsStr::new("PATH")).then_some(value))
            .flatten()
            .expect("the command has a PATH of its own");
        assert_eq!(
            std::env::split_paths(path).next().as_deref(),
            Some(forge_cli_dir()),
            "the forge CLI stand-ins come before the person's"
        );

        command.env("JOY_SESSION", "joy_s_of-the-case");
        assert!(command.get_envs().any(|(key, value)| {
            key == OsStr::new("JOY_SESSION") && value == Some(OsStr::new("joy_s_of-the-case"))
        }));

        sweep();
        for name in ["JOY_SESSION", "JOY_USER", "GIT_AUTHOR_EMAIL"] {
            assert!(std::env::var_os(name).is_none(), "{name} left the process");
        }
        assert!(inherited_state().is_empty());
        let entry = keyring::Entry::new("joy-test-env", "probe").expect("an entry");
        assert!(
            matches!(
                entry.get_password(),
                Err(keyring::Error::NoStorageAccess(_))
            ),
            "and the process meets no credential store"
        );

        #[cfg(target_os = "linux")]
        {
            // SAFETY: asks for the number of the session keyring, no more.
            let found = unsafe { libc::syscall(libc::SYS_keyctl, 0, -3, 0) };
            assert_eq!(found, -1, "nor the kernel's keys");
            let error = std::io::Error::last_os_error();
            assert_eq!(error.raw_os_error(), Some(libc::EPERM));
        }
    }
}
