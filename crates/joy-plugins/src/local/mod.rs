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

use crate::services::{Config, Server, Storage, StorageScope, Zone};
use crate::{Field, FieldScope, Plugin};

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
    /// where a setting lives, so none of them counts.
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

impl Files {
    /// What the plugin declared under `key`; nothing where it declared none,
    /// or does not say.
    fn declared(&self, key: &str) -> Option<Field> {
        let plugin = self.plugin.as_ref()?;
        plugin
            .settings()
            .ok()?
            .into_iter()
            .find(|field| field.key == key)
    }
}

impl Config for Files {
    fn get(&self, key: &str) -> Option<String> {
        let field = self.declared(key)?;
        if field.per_server || field.secret {
            return None;
        }
        let layers = read_layers(&field, self.root.as_deref());
        self.files.setting_in_force(&layers, key)
    }

    fn servers(&self) -> Vec<Server> {
        let per_server: Vec<String> = self
            .plugin
            .as_ref()
            .and_then(|plugin| plugin.settings().ok())
            .into_iter()
            .flatten()
            .filter(|field| field.per_server && !field.secret)
            .map(|field| field.key)
            .collect();
        self.files
            .servers_in(Layer::Person)
            .into_iter()
            .map(|written| Server {
                name: written.name,
                address: written.address,
                values: written
                    .values
                    .into_iter()
                    .filter(|(key, _)| per_server.contains(key))
                    .collect(),
            })
            .collect()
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

/// The files a setting is read from: only those its declaration allows.
fn read_layers<'a>(field: &Field, root: Option<&'a Path>) -> Vec<Layer<'a>> {
    match (field.scope, root) {
        (FieldScope::Global, _) => vec![Layer::Person],
        (FieldScope::Project, Some(root)) if field.personal => {
            vec![Layer::Project(root), Layer::PersonInProject(root)]
        }
        (FieldScope::Project, Some(root)) => vec![Layer::Project(root)],
        (FieldScope::Project, None) => Vec::new(),
    }
}

/// Whether the value of this setting is shared through the project's Git.
pub fn is_shared(field: &Field) -> bool {
    field.scope == FieldScope::Project && !field.personal
}

/// Changes one setting where its declaration says it lives: global ones in the
/// machine's file, project ones in the project's, personal ones of a project in
/// the person's own file there. Nothing else decides, and a global setting
/// never touches the repository. `server` names the server of a setting declared
/// per server.
pub fn change_setting(
    plugin: &Plugin,
    root: Option<&Path>,
    key: &str,
    server: Option<&str>,
    value: Option<&str>,
) -> Result<(), Error> {
    let field = plugin
        .settings()?
        .into_iter()
        .find(|field| field.key == key)
        .ok_or_else(|| Error::Invalid(format!("{} has no setting {key}", plugin.manifest().id)))?;
    let files = PluginFiles::new(&plugin.manifest().id)?;
    match (field.per_server, server) {
        (true, Some(server)) => {
            return files.change_server_value(Layer::Person, server, key, value);
        }
        (true, None) => return Err(Error::Invalid(format!("{key} belongs to a server"))),
        (false, Some(_)) => return Err(Error::Invalid(format!("{key} belongs to no server"))),
        (false, None) => {}
    }
    let layer = match (field.scope, root) {
        (FieldScope::Global, _) => Layer::Person,
        (FieldScope::Project, None) => {
            return Err(Error::Unavailable("no project is open".into()));
        }
        (FieldScope::Project, Some(root)) if field.personal => Layer::PersonInProject(root),
        (FieldScope::Project, Some(root)) => Layer::Project(root),
    };
    files.change_setting(layer, key, value)
}
