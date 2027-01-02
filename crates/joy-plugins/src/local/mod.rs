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
    built_in: bool,
}

/// The variable that turns the values plugins ship with them off: set to `off`
/// by a host that is not somebody's own computer.
const BUILT_IN_VALUES: &str = "JOY_BUILT_IN_VALUES";

/// Whether built-in values count, given the value of [`BUILT_IN_VALUES`].
fn built_in_counts(value: Option<&str>) -> bool {
    value != Some("off")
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
            built_in: built_in_counts(std::env::var(BUILT_IN_VALUES).ok().as_deref()),
        })
    }

    /// The values a plugin's maker ships with it do not count: a host that is
    /// not somebody's own computer says so here.
    pub fn without_built_in(mut self) -> Files {
        self.built_in = false;
        self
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

impl Files {
    /// Where the person set no value, the one that comes with the plugin, also
    /// for a known server the person never listed.
    fn add_built_in(&self, servers: &mut Vec<Server>) {
        let Some(plugin) = self.plugin.as_ref() else {
            return;
        };
        let fields = plugin.settings().unwrap_or_default();
        let same =
            |one: &str, other: &str| one.trim_end_matches('/') == other.trim_end_matches('/');
        for field in fields
            .iter()
            .filter(|field| field.per_server && !field.secret)
        {
            for shipped in field.built_in.iter() {
                let Some(address) = shipped.address.as_deref() else {
                    continue;
                };
                let at = match servers
                    .iter()
                    .position(|server| same(&server.address, address))
                {
                    Some(at) => at,
                    None => {
                        let name = address.split_once("://").map_or(address, |(_, name)| name);
                        servers.push(Server {
                            name: name.to_string(),
                            address: address.to_string(),
                            values: Default::default(),
                        });
                        servers.len() - 1
                    }
                };
                let values = &mut servers[at].values;
                if !values.iter().any(|(key, _)| *key == field.key) {
                    values.push((field.key.clone(), shipped.value.clone()));
                }
            }
        }
    }
}

impl Config for Files {
    fn get(&self, key: &str) -> Option<String> {
        let field = self.declared(key)?;
        if field.per_server || field.secret {
            return None;
        }
        let layers = read_layers(&field, self.root.as_deref());
        let set = self.files.setting_in_force(&layers, key);
        set.filter(|value| !value.is_empty()).or_else(|| {
            let shipped = field.built_in_value(None);
            shipped.filter(|_| self.built_in).map(str::to_string)
        })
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
        let mut servers: Vec<Server> = self
            .files
            .servers_in(Layer::Person)
            .into_iter()
            .map(|written| Server {
                name: written.name,
                address: written.address,
                values: written
                    .values
                    .into_iter()
                    .filter(|(key, value)| per_server.contains(key) && !value.is_empty())
                    .collect(),
            })
            .collect();
        if self.built_in {
            self.add_built_in(&mut servers);
        }
        servers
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

/// For whom a setting's value is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueFor {
    /// The project's value, the same for everybody and versioned with the
    /// project. Only a project setting has one.
    Everybody,
    /// The person's own value: over the project's for a project setting that
    /// allows it, the one value on this machine for a global one.
    Me,
}

/// Whether a value written for `whom` is shared through the project's Git.
pub fn is_shared(field: &Field, whom: ValueFor) -> bool {
    layer_for(field, whom).is_ok_and(|layer| layer == LayerOf::Project)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayerOf {
    Person,
    Project,
    PersonInProject,
}

fn layer_for(field: &Field, whom: ValueFor) -> Result<LayerOf, Error> {
    match (field.scope, whom) {
        (FieldScope::Global, _) => Ok(LayerOf::Person),
        (FieldScope::Project, ValueFor::Everybody) => Ok(LayerOf::Project),
        (FieldScope::Project, ValueFor::Me) if field.personal => Ok(LayerOf::PersonInProject),
        (FieldScope::Project, ValueFor::Me) => Err(Error::Invalid(format!(
            "{} is the same for everybody in the project, so nobody sets it for themselves",
            field.key
        ))),
    }
}

/// Changes one setting where its declaration says it lives: a global one in the
/// machine's file and never in a repository, a project one in the project's
/// files. `whom` chooses between the project's value for everybody and the
/// person's own value where the declaration has both; the other is refused.
/// `server` names the server of a setting declared per server.
pub fn change_setting(
    plugin: &Plugin,
    root: Option<&Path>,
    key: &str,
    server: Option<&str>,
    whom: ValueFor,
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
    let kind = layer_for(&field, whom)?;
    let layer = match (kind, root) {
        (LayerOf::Person, _) => Layer::Person,
        (_, None) => return Err(Error::Unavailable("no project is open".into())),
        (LayerOf::Project, Some(root)) => Layer::Project(root),
        (LayerOf::PersonInProject, Some(root)) => Layer::PersonInProject(root),
    };
    files.change_setting(layer, key, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(scope: FieldScope, personal: bool) -> Field {
        Field {
            key: "view".into(),
            label: "View".into(),
            kind: "text".into(),
            scope,
            personal,
            per_server: false,
            required: false,
            secret: false,
            default_value: None,
            built_in: Vec::new(),
        }
    }

    #[test]
    fn built_in_values_count_unless_the_host_says_off() {
        assert!(built_in_counts(None));
        assert!(built_in_counts(Some("on")));
        assert!(built_in_counts(Some("")));
        assert!(!built_in_counts(Some("off")));
    }

    #[test]
    fn the_declaration_allows_and_the_caller_chooses_for_whom() {
        use FieldScope::{Global, Project};
        let value = |field: &Field, whom| layer_for(field, whom).map(|kind| kind as u8);
        let (both, shared, global) = (
            field(Project, true),
            field(Project, false),
            field(Global, true),
        );
        assert_eq!(
            value(&both, ValueFor::Everybody),
            Ok(LayerOf::Project as u8)
        );
        assert_eq!(
            value(&both, ValueFor::Me),
            Ok(LayerOf::PersonInProject as u8)
        );
        assert_eq!(
            value(&shared, ValueFor::Everybody),
            Ok(LayerOf::Project as u8)
        );
        assert!(value(&shared, ValueFor::Me).is_err());
        assert_eq!(
            value(&global, ValueFor::Everybody),
            Ok(LayerOf::Person as u8)
        );
        assert_eq!(value(&global, ValueFor::Me), Ok(LayerOf::Person as u8));
        assert!(is_shared(&both, ValueFor::Everybody) && !is_shared(&both, ValueFor::Me));
        assert!(!is_shared(&global, ValueFor::Me));
    }
}
