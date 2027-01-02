// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The services of a host on the person's own machine, for the CLI and the
//! desktop app.

mod exec;
mod library;
mod machine;
mod package;
mod permissions;
mod redirect;
mod secrets;
mod takeover;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use joy_core::plugins::files::{Layer, PluginFiles, SharedData};
use joy_core::plugins::Error;

pub use exec::Programs;
pub use library::{Found, Library, Places, Source};
pub use machine::{Chosen, Machine, Person, Unlocked};
pub use package::{package_command, PackageTask};
pub use permissions::{Permissions, Standing};
pub use redirect::Redirects;
pub use secrets::{Holder, Keychain};
pub use takeover::take_over;

use crate::servers;
use crate::services::{Config, Server, Storage, StorageScope, Zone};
use crate::Plugin;

/// Settings and data in joy's own files. One value serves one call of the
/// plugin: shared data is read once, and again after the plugin took a lock.
pub struct Files {
    files: PluginFiles,
    root: Option<PathBuf>,
    plugin: Option<Arc<Plugin>>,
    shared: Mutex<Option<SharedData>>,
}

impl Files {
    /// `root` is the open project. Without the plugin itself nobody can say
    /// which of a server's values the project may set, so none of them counts.
    pub fn new(plugin: &str, root: Option<&Path>) -> Result<Files, Error> {
        Ok(Files {
            files: PluginFiles::new(plugin)?,
            root: root.map(Path::to_path_buf),
            plugin: None,
            shared: Mutex::new(None),
        })
    }

    pub fn of(plugin: &Arc<Plugin>, root: Option<&Path>) -> Result<Files, Error> {
        Ok(Files {
            plugin: Some(plugin.clone()),
            ..Files::new(&plugin.manifest().id, root)?
        })
    }

    fn project(&self) -> Result<&Path, Error> {
        self.root
            .as_deref()
            .ok_or_else(|| Error::Unavailable("no project is open".into()))
    }

    fn with_shared<T>(
        &self,
        work: impl FnOnce(&Path, &mut SharedData) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let root = self.project()?;
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let data = match shared.take() {
            Some(data) => data,
            None => self.files.shared_data(root)?,
        };
        work(root, shared.insert(data))
    }

    /// Where data of this machine belongs, `None` for the person's own.
    fn place(&self, scope: StorageScope) -> Result<Option<&Path>, Error> {
        match scope {
            StorageScope::User => Ok(None),
            _ => self.project().map(Some),
        }
    }
}

impl Config for Files {
    fn get(&self, key: &str) -> Option<String> {
        self.files.setting(self.root.as_deref(), key)
    }

    fn servers(&self) -> Vec<Server> {
        let root = self.root.as_deref();
        let layer = |shared, layer| servers::Layer {
            shared,
            servers: self.files.servers_in(layer),
        };
        let mut layers = Vec::new();
        layers.extend(root.map(|root| layer(true, Layer::Project(root))));
        layers.push(layer(false, Layer::Person));
        layers.extend(root.map(|root| layer(true, Layer::PersonInProject(root))));
        if layers
            .iter()
            .all(|one| !one.shared || one.servers.is_empty())
        {
            return servers::in_force(layers, &[], &[]);
        }
        let plugin = self.plugin.as_ref();
        match plugin.and_then(|plugin| Some((plugin.known(), plugin.addresses()?))) {
            Some((known, addresses)) => servers::in_force(layers, known, addresses),
            None => {
                let shared = layers.iter_mut().filter(|one| one.shared);
                shared
                    .flat_map(|one| &mut one.servers)
                    .for_each(|server| server.values.clear());
                servers::in_force(layers, &[], &[])
            }
        }
    }
}

impl Storage for Files {
    fn keys(&self, scope: StorageScope) -> Result<Vec<String>, Error> {
        match scope {
            StorageScope::ProjectShared => self.with_shared(|_, data| Ok(data.keys())),
            _ => Ok(self
                .files
                .local_data(self.place(scope)?)?
                .into_keys()
                .collect()),
        }
    }

    fn get(&self, scope: StorageScope, key: &str) -> Result<Option<String>, Error> {
        match scope {
            StorageScope::ProjectShared => {
                self.with_shared(|_, data| Ok(data.get(key).map(str::to_string)))
            }
            _ => Ok(self.files.local_data(self.place(scope)?)?.remove(key)),
        }
    }

    fn set(&self, scope: StorageScope, key: &str, value: Option<&str>) -> Result<(), Error> {
        match scope {
            StorageScope::ProjectShared => {
                self.with_shared(|root, data| self.files.change_shared_data(root, data, key, value))
            }
            _ => self.files.change_local_data(self.place(scope)?, key, value),
        }
    }

    fn lock(&self, scope: StorageScope, key: &str, wait: Duration) -> Option<Box<dyn Send + Sync>> {
        let lock = self
            .place(scope)
            .and_then(|root| self.files.lock(root, key, wait));
        match lock {
            Ok(lock) => {
                let lock = lock?;
                *self.shared.lock().unwrap_or_else(|e| e.into_inner()) = None;
                Some(Box::new(lock))
            }
            Err(error) => {
                tracing::warn!(%error, "a plugin gets no lock");
                None
            }
        }
    }
}

/// The time zone of this machine.
pub fn zone() -> Zone {
    Arc::new(|at| {
        chrono::DateTime::from_timestamp(at, 0).map_or(0, |at| {
            at.with_timezone(&chrono::Local).offset().local_minus_utc()
        })
    })
}

/// Changes one setting where joy keeps it: a personal one for this person in
/// this project, or without a project in all; any other for everybody in the
/// project.
pub fn change_setting(
    plugin: &str,
    root: Option<&Path>,
    personal: bool,
    key: &str,
    value: Option<&str>,
) -> Result<(), Error> {
    let layer = match (personal, root) {
        (true, Some(root)) => Layer::PersonInProject(root),
        (true, None) => Layer::Person,
        (false, Some(root)) => Layer::Project(root),
        (false, None) => return Err(Error::Unavailable("no project is open".into())),
    };
    PluginFiles::new(plugin)?.change_setting(layer, key, value)
}
