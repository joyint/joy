// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Credentials in the operating system's store, and where it has none, in a
//! file only this person can read.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use joy_core::keychain;
use joy_core::plugins::files::valid_id;
use joy_core::plugins::Error;
use joy_core::util::{file_lock, private_file};
use sha2::{Digest, Sha256};

use crate::services::{SecretScope, Secrets};

const SERVICE: &str = "joy-plugins";
/// A store that waits for a person who sees no question would wait for ever.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// Who a plugin's credentials belong to, besides the plugin's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holder {
    /// The maker whose signature joy has checked.
    Maker(String),
    /// A plugin of an unknown maker: exactly this file.
    File(PathBuf),
    /// joy, for what it keeps about a plugin and never shows it.
    Joy,
}

pub struct Keychain {
    plugin: String,
    holder: String,
    project: Option<String>,
    file: PathBuf,
    read_only: bool,
}

impl Keychain {
    /// `root` is the open project.
    pub fn new(plugin: &str, holder: &Holder, root: Option<&Path>) -> Result<Keychain, Error> {
        if !valid_id(plugin) {
            return Err(Error::Invalid(format!("{plugin:?} is no plugin id")));
        }
        let state = joy_core::store::state_base_dir().ok_or_else(|| {
            Error::Unavailable("joy finds no place for credentials: HOME is unset".into())
        })?;
        let project = root
            .map(joy_core::auth::session::project_id)
            .transpose()
            .map_err(|e| Error::Failed(e.to_string()))?;
        Ok(Keychain {
            plugin: plugin.to_string(),
            holder: match holder {
                Holder::Maker(name) => format!("maker {name}"),
                Holder::Joy => "joy".to_string(),
                Holder::File(path) => format!(
                    "file {}",
                    std::fs::canonicalize(path)
                        .unwrap_or_else(|_| path.clone())
                        .display()
                ),
            },
            project,
            file: state.join("joy").join("plugins").join("credentials.json"),
            read_only: false,
        })
    }

    /// The same credentials for somebody who acts for the person and may not
    /// change them.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    fn entry(&self, scope: SecretScope, address: &str, key: &str) -> Result<String, Error> {
        let address = address.trim().trim_end_matches('/').to_ascii_lowercase();
        if address.is_empty() {
            return Err(Error::Invalid("a credential belongs to an address".into()));
        }
        let project = match scope {
            SecretScope::UserInProject => self
                .project
                .as_deref()
                .ok_or_else(|| Error::Unavailable("no project is open".into()))?,
            SecretScope::Server => "for a server",
            SecretScope::User => "",
        };
        let whose = format!("{}\n{project}\n{address}\n{key}", self.holder);
        let whose = hex::encode(Sha256::digest(whose.as_bytes()));
        Ok(format!("{}|{address}|{key}|{whose}", self.plugin))
    }

    fn change_file(
        &self,
        change: impl FnOnce(&mut BTreeMap<String, String>) -> bool,
    ) -> Result<(), Error> {
        let failed = |e: &dyn std::fmt::Display| {
            Error::Failed(format!("{} cannot be written: {e}", self.file.display()))
        };
        if let Some(dir) = self.file.parent() {
            private_file::create_private_dir_all(dir).map_err(|e| failed(&e))?;
        }
        let _held =
            file_lock::exclusive(&self.file.with_extension("lock"), file_lock::DEFAULT_WAIT)
                .map_err(|e| failed(&e))?;
        let mut entries = self.read_file()?;
        if !change(&mut entries) {
            return Ok(());
        }
        let text = serde_json::to_vec_pretty(&entries).map_err(|e| failed(&e))?;
        private_file::write_private(&self.file, &text).map_err(|e| failed(&e))
    }

    fn read_file(&self) -> Result<BTreeMap<String, String>, Error> {
        let failed = |e: &dyn std::fmt::Display| {
            Error::Failed(format!("{} cannot be read: {e}", self.file.display()))
        };
        match std::fs::read_to_string(&self.file) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| failed(&e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(failed(&e)),
        }
    }
}

impl Secrets for Keychain {
    fn get(&self, scope: SecretScope, address: &str, key: &str) -> Result<Option<String>, Error> {
        let entry = self.entry(scope, address, key)?;
        let asked = entry.clone();
        match in_store(move || keychain::get(SERVICE, &asked)) {
            Some(Ok(secret)) => Ok(Some(secret)),
            _ => Ok(self.read_file()?.remove(&entry)),
        }
    }

    fn set(
        &self,
        scope: SecretScope,
        address: &str,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), Error> {
        if scope == SecretScope::Server {
            return Err(Error::Denied(
                "a server's secret is set by the person with `joy <plugin> config set`, \
                 never by the plugin"
                    .into(),
            ));
        }
        self.write(scope, address, key, value)
    }
}

impl Keychain {
    /// What the person enters for a server, which the plugin may only read.
    pub fn set_for_server(
        &self,
        address: &str,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), Error> {
        self.write(SecretScope::Server, address, key, value)
    }

    fn write(
        &self,
        scope: SecretScope,
        address: &str,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), Error> {
        if self.read_only {
            return Err(Error::Denied(
                "only the person changes their own sign-in".into(),
            ));
        }
        let entry = self.entry(scope, address, key)?;
        let Some(secret) = value else {
            let gone = entry.clone();
            in_store(move || keychain::delete(SERVICE, &gone));
            return self.change_file(|entries| entries.remove(&entry).is_some());
        };
        let (name, text) = (entry.clone(), secret.to_string());
        let stored = in_store(move || {
            keychain::set(SERVICE, &name, &text)?;
            keychain::get(SERVICE, &name).map(|found| found == text)
        });
        if matches!(stored, Some(Ok(true))) {
            return self.change_file(|entries| entries.remove(&entry).is_some());
        }
        self.change_file(|entries| {
            entries.insert(entry, secret.to_string());
            true
        })
    }
}

fn in_store<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    in_store_within(ANSWERS_WITHIN, call)
}

/// One call into the store, `None` when it did not answer. Once silent it is
/// not asked again in this process.
pub(super) fn in_store_within<T: Send + 'static>(
    bound: Duration,
    call: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    static SILENT: AtomicBool = AtomicBool::new(false);
    if SILENT.load(Ordering::Relaxed) {
        return None;
    }
    let (answer, answered) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = answer.send(call());
    });
    let answer = answered.recv_timeout(bound).ok();
    if answer.is_none() {
        SILENT.store(true, Ordering::Relaxed);
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_that_does_not_answer_leaves_the_file_only_the_person_reads() {
        let home = tempfile::tempdir().unwrap();
        for name in ["HOME", "XDG_STATE_HOME", "LOCALAPPDATA"] {
            std::env::set_var(name, home.path());
        }
        let (_busy, never) = std::sync::mpsc::channel::<()>();
        assert!(in_store_within(Duration::from_millis(1), move || never.recv()).is_none());
        let keychain = Keychain::new("example", &Holder::Joy, None).unwrap();
        let (user, server) = (SecretScope::User, "https://git.example.com");

        keychain.set(user, server, "token", Some("s3cr3t")).unwrap();

        let text = std::fs::read_to_string(&keychain.file).unwrap();
        assert!(text.contains("s3cr3t"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&keychain.file).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }
        let kept = keychain.get(user, server, "token").unwrap();
        assert_eq!(kept.as_deref(), Some("s3cr3t"));
        keychain.set(user, server, "token", None).unwrap();
        assert_eq!(keychain.get(user, server, "token").unwrap(), None);
    }

    #[test]
    fn a_secret_the_person_sets_for_a_server_is_read_by_the_plugin_and_never_set_by_it() {
        let home = tempfile::tempdir().unwrap();
        for name in ["HOME", "XDG_STATE_HOME", "LOCALAPPDATA"] {
            std::env::set_var(name, home.path());
        }
        let server = "https://git.example.com";
        let person = Keychain::new("example", &Holder::Joy, None).unwrap();
        let plugin = Keychain::new("example", &Holder::Joy, None).unwrap();

        person
            .set_for_server(server, "client-secret", Some("s3cr3t"))
            .unwrap();

        let read = plugin.get(SecretScope::Server, server, "client-secret");
        assert_eq!(read.unwrap().as_deref(), Some("s3cr3t"));
        let refused = plugin.set(SecretScope::Server, server, "client-secret", Some("x"));
        assert!(matches!(refused, Err(Error::Denied(_))), "{refused:?}");
        let kept = plugin.get(SecretScope::Server, server, "client-secret");
        assert_eq!(kept.unwrap().as_deref(), Some("s3cr3t"));
        let own = plugin.get(SecretScope::User, server, "client-secret");
        assert_eq!(own.unwrap(), None);
    }
}
