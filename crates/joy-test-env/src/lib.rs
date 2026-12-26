// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a joy test never inherits from the person's shell and session,
//! said once (JOY-02BB-C7).
//!
//! A developer's shell carries joy's own state: `JOY_SESSION` of the
//! project they work in, sometimes `JOY_USER` or `JOY_PASSPHRASE`, and
//! git's identity variables. A test that starts `joy`, or calls joy-core
//! in its own process, inherits all of it unless it says otherwise, and
//! then answers for the developer instead of for the person the case
//! built. Every test binary used to keep its own list of what to remove,
//! and the lists drifted: with those three variables set, 47 cases in 10
//! binaries failed on a machine where CI was green.
//!
//! The rule is a prefix, not a list, so a variable joy learns to read
//! tomorrow is covered the day it is added: a test inherits no variable
//! whose name starts with `JOY_`, and none of [`GIT_IDENTITY`]. What a
//! case wants set, it sets itself, after this.
//!
//! The operating system's credential store is the third thing a test
//! must not reach. The forge connector keeps tokens there and the
//! desktop app its remembered seed and platform session, and a test that
//! reaches it reads and writes the developer's own keychain. On
//! 2026-10-04 gnome-keyring aborted during a run of this suite, on a
//! client that was gone in the middle of its negotiation; a watch on the
//! bus then showed the suite asking the Secret Service for its test
//! hosts. Every call into that store goes through one door,
//! `joy_core::keychain`, which builds its entries with keyring's default
//! credential builder. The sweep replaces that builder in this process
//! with [`NoStore`], a store that answers every call as unavailable: the
//! test meets a machine without a credential store, on every system, and
//! every caller takes the fallback it already has, the connector its
//! 0600 file. The product has no switch for it; the store is replaced in
//! the test process alone. A process a test starts is the real product
//! and meets the store of the machine it runs on.
//!
//! The fourth is the person's forge CLI. joy asks `gh`, `glab` and `tea`
//! for the token they hold, so that nobody signs in twice, and a test
//! that runs with the developer's PATH asks the developer's own `gh` and
//! is handed their real token. So a test finds stand-ins first on PATH
//! ([`forge_cli_dir`]): the three programs, installed and signed in
//! nowhere, the same on every machine. A case that needs a `gh` that
//! answers puts its own before them, as `forge_sign_in.rs` does. The
//! variables those CLIs and joy take a token or a config directory from
//! ([`FORGE_CLI`]) are not inherited either. Unix only: Windows starts a
//! program by its `.exe`, which a script cannot stand in for.
//!
//! The fifth is another case's server. A case that needs an address
//! nobody answers at must not free a port and point joy at it: under
//! cargo-nextest every case is a process of its own and they run side by
//! side, so the port a case let go of is handed to the next fake forge
//! another case binds, and joy is answered by that one. On 2026-12-01 a
//! token check aimed at such a port got a fake's 404 and read it as a
//! refused token (JOY-02EB-84). [`ClosedPort`] keeps the port: bound and
//! never listening, so every connection to it is refused and no other
//! socket is given it while the case runs.
//!
//! What this crate does NOT take away is the person's home directory. A
//! case that reads `~/.config/gh/hosts.yml` or `~/.gitconfig` through
//! joy has to bring its own HOME, as the cases about identity do.
//!
//! Two entries, one for each way a test reaches joy:
//!
//! - [`isolate!`] once in the root of every test binary: each file
//!   directly under a `tests` directory, and under `#[cfg(test)]` the
//!   root of every crate (`lib.rs`, `main.rs`, `src/bin/*.rs`). It sweeps
//!   the process when the binary loads, before the first case runs, so
//!   everything a case reaches in its own process, and everything
//!   joy-core starts from there, runs without the person's session and
//!   without their credential store.
//! - [`command`] for every process a test starts itself, `joy` and
//!   anything that may start it (a hook, a shell).
//!
//! Which case reaches the outside cannot be read off its source
//! (`sign_in_against_fakes` sets no variable and still had the person's
//! `gh` ask their keychain; a unit test in joy-forge-net's `src` ran
//! their `glab`), which is why the rule is per binary and leaves out
//! only what lies below it: this crate, and joy-process, which this
//! crate is built on and whose cases start nothing but their own test
//! binary. `just guard-test-env` holds both halves.

use std::ffi::{OsStr, OsString};
use std::process::Command;

/// The prefix of every variable joy reads for itself.
pub const JOY_PREFIX: &str = "JOY_";

/// The variables git, and joy with it, take a person's address from
/// when no config names one.
pub const GIT_IDENTITY: [&str; 3] = ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL", "EMAIL"];

/// The variables a forge CLI, and joy with it, takes a token or its
/// config directory from.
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

/// The directory of the forge CLI stand-ins, written by this crate's
/// build script: `gh`, `glab` and `tea`, installed and signed in nowhere.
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

/// A credential store that answers every call as unavailable: a machine
/// without one. [`isolate!`] installs it as keyring's default builder,
/// so `joy_core::keychain` in a test binary never reaches the person's
/// keychain.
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

/// The session bus address a process a test starts is given: a path
/// that cannot exist, so no Secret Service answers it and the real
/// product meets a Linux machine without a credential store. This is
/// the machine's environment, not a switch of the product; elsewhere the
/// variable means nothing.
pub const NO_SESSION_BUS: &str = "unix:path=/dev/null/no-session-bus";

/// Is `name` a variable a test must not inherit?
///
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

/// The variables of this process, right now, that a test must not
/// inherit.
pub fn inherited_state() -> Vec<OsString> {
    std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| is_inherited_state(name))
        .collect()
}

/// A [`Command`] for `program` that inherits none of the person's joy
/// state: [`joy_process::command`], with every variable of
/// [`inherited_state`] removed, the forge CLI stand-ins first on PATH
/// and [`NO_SESSION_BUS`] as its session bus. A case that wants one of
/// them sets it on the returned command.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = joy_process::command(program);
    for name in inherited_state() {
        command.env_remove(name);
    }
    command.env("PATH", path_without_the_persons_forge_clis());
    command.env("DBUS_SESSION_BUS_ADDRESS", NO_SESSION_BUS);
    command
}

/// Sweep THIS process: remove the person's joy state, replace the
/// credential store with [`NoStore`] and put the forge CLI stand-ins
/// first on PATH.
fn sweep() {
    for name in inherited_state() {
        std::env::remove_var(name);
    }
    keyring::set_default_credential_builder(Box::new(NoStore));
    std::env::set_var("PATH", path_without_the_persons_forge_clis());
}

/// [`sweep`], once per process. This is what [`isolate!`] runs when the
/// test binary loads; nothing else has to call it.
///
/// Once, because the environment is process wide and the cases of a
/// binary run side by side: a second sweep would take away what a case
/// has set for itself in the meantime.
pub fn scrub_process() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(sweep);
}

/// Leave the person's shell and session when this test binary LOADS,
/// before its first case runs: [`scrub_process`], from a function the
/// loader calls ahead of `main`.
///
/// Once in the root of every test binary, see the crate documentation.
/// Rust has no hook that runs before the tests of a binary, and a call
/// at the start of every case is a line somebody forgets, in the one
/// case that then reaches the developer's keychain. The loader has such
/// a hook on every system joy builds for, and this is its plain form: a
/// function pointer in the section the loader runs through before
/// `main` (`.init_array` on ELF, `__mod_init_func` on Mach-O,
/// `.CRT$XCU` on Windows). At that point the process has one thread, so
/// moving the environment there races with nothing, and no case has
/// asked the credential store anything yet.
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

/// Everything joy keeps about the project at `root` and its members, as
/// one text: project.yaml and the member files under `.joy/members`
/// (JI-019D-46). A case that asks "is this recorded for a member" reads
/// this and does not have to know which file holds it.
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

/// A loopback address that refuses every connection, and that no other
/// socket is given for as long as this value lives (see the fifth point
/// above). Bound and never listening: a connect is answered with a reset
/// at once, which is what a forge that is down looks like to joy.
///
/// macOS drops a connection to such a socket without an answer, so the
/// port there is one nobody holds, taken from below the range the system
/// hands out by itself (49152 and up): no `bind` to port 0 is given it.
pub struct ClosedPort {
    _socket: Option<socket2::Socket>,
    addr: std::net::SocketAddr,
}

impl ClosedPort {
    /// Take a free port on 127.0.0.1 and keep it.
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

    /// Take a free port on 127.0.0.1 and keep it.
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

    /// The port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The base URL a connector or a remote is pointed at.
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
        // Asked for by number: refused while the closed port lives. On
        // macOS nothing holds the port, and no case asks by number.
        #[cfg(not(target_os = "macos"))]
        assert!(std::net::TcpListener::bind(("127.0.0.1", closed.port())).is_err());
        // Asked for by "any free port": never handed out. Enough binds to
        // walk past it many times over, each port let go at once, which is
        // how a fake forge's freed port came back to the next fake.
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
        // The case of a name counts where the system says it does.
        assert_eq!(is_inherited_state(OsStr::new("joy_session")), cfg!(windows));
    }

    /// The stand-ins are programs, and they know nobody.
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

    /// ONE case for everything that moves the environment of this
    /// process, which is process wide: a second case beside it would
    /// read what this one set.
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

        // What the case sets after that stands.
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
    }
}
