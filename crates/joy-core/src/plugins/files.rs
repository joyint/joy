// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Where joy keeps a plugin's settings and data, and how it writes them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_yaml_ng::{Mapping, Value};
use sha2::{Digest, Sha256};

use super::data::Data;
use super::Error;
use crate::store_fs;
use crate::util::file_lock::{self, FileLock, LockError};

pub const DATA_FILE: &str = "data.yaml";
const SETTINGS_FILE: &str = "config.yaml";
const SHARED_SETTINGS_FILE: &str = "config.defaults.yaml";

/// The key a settings file lists servers under.
const SERVERS: &str = "servers";

/// A plugin's id is a directory name on every system.
pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// One file of settings; the later layer wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer<'a> {
    /// For everybody in the project.
    Project(&'a Path),
    /// For this person, in every project.
    Person,
    /// For this person, in this project.
    PersonInProject(&'a Path),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub address: String,
    pub values: BTreeMap<String, String>,
}

/// A plugin's shared data and the text of the file it was read from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedData {
    text: String,
    data: Data,
}

impl SharedData {
    fn parse(text: String) -> Result<SharedData, Error> {
        let data = Data::parse(&text)?;
        Ok(SharedData { text, data })
    }

    pub fn keys(&self) -> Vec<String> {
        self.data.keys()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.data.get(key)
    }
}

/// The files of one plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginFiles {
    id: String,
}

impl PluginFiles {
    pub fn new(id: &str) -> Result<PluginFiles, Error> {
        if !valid_id(id) {
            return Err(Error::Invalid(format!("{id:?} is no plugin id")));
        }
        Ok(PluginFiles { id: id.to_string() })
    }

    /// The plugin's directory in a project.
    pub fn project_dir(&self, root: &Path) -> PathBuf {
        crate::store::joy_dir(root).join("plugins").join(&self.id)
    }

    pub fn settings_path(&self, layer: Layer) -> PathBuf {
        match layer {
            Layer::Project(root) => self.project_dir(root).join(SHARED_SETTINGS_FILE),
            Layer::PersonInProject(root) => self.project_dir(root).join(SETTINGS_FILE),
            Layer::Person => {
                let own = crate::store::global_config_path();
                let dir = own.parent().unwrap_or(Path::new("."));
                dir.join("plugins").join(&self.id).join(SETTINGS_FILE)
            }
        }
    }

    /// The value in force, `None` when no layer holds one.
    pub fn setting(&self, root: Option<&Path>, key: &str) -> Option<String> {
        self.layers(root)
            .into_iter()
            .rev()
            .find_map(|layer| scalar(layer.get(key)?))
    }

    /// The value one layer holds, whichever is in force.
    pub fn setting_in(&self, layer: Layer, key: &str) -> Result<Option<String>, Error> {
        let settings = read_mapping(&self.settings_path(layer))?;
        Ok(settings.get(key).and_then(scalar))
    }

    /// The servers of all layers as they are written; for the same address the
    /// later layer's values win.
    pub fn servers(&self, root: Option<&Path>) -> Vec<Server> {
        let mut servers: Vec<Server> = Vec::new();
        for layer in self.layers(root) {
            for server in listed_servers(&layer) {
                match servers.iter_mut().find(|s| s.address == server.address) {
                    Some(known) => {
                        known.name = server.name;
                        known.values.extend(server.values);
                    }
                    None => servers.push(server),
                }
            }
        }
        servers
    }

    /// The servers one layer lists.
    pub fn servers_in(&self, layer: Layer) -> Vec<Server> {
        listed_servers(&self.layer(layer))
    }

    fn layers(&self, root: Option<&Path>) -> Vec<Mapping> {
        let mut layers = Vec::new();
        layers.extend(root.map(Layer::Project));
        layers.push(Layer::Person);
        layers.extend(root.map(Layer::PersonInProject));
        layers.into_iter().map(|layer| self.layer(layer)).collect()
    }

    fn layer(&self, layer: Layer) -> Mapping {
        let path = self.settings_path(layer);
        read_mapping(&path).unwrap_or_else(|e| {
            tracing::warn!(path = %path.display(), error = %e, "plugin settings skipped");
            Mapping::new()
        })
    }

    /// `None` removes the key from this layer.
    pub fn change_setting(
        &self,
        layer: Layer,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), Error> {
        if key == SERVERS {
            return Err(Error::Invalid(format!("{key:?} is no setting")));
        }
        self.change_settings(layer, |settings| match value {
            Some(value) => {
                settings.insert(Value::from(key), Value::from(value));
            }
            None => {
                settings.remove(key);
            }
        })
    }

    /// Adds the server, or replaces the one with the same address.
    pub fn change_server(&self, layer: Layer, server: &Server) -> Result<(), Error> {
        self.change_settings(layer, |settings| {
            let mut servers = listed_servers(settings);
            match servers.iter_mut().find(|s| s.address == server.address) {
                Some(known) => *known = server.clone(),
                None => servers.push(server.clone()),
            }
            list_servers(settings, &servers);
        })
    }

    /// Sets one value of the server at `address`, which is added when it is
    /// not listed. `None` removes the value, and with its last value the server.
    pub fn change_server_value(
        &self,
        layer: Layer,
        address: &str,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), Error> {
        if matches!(key, "name" | "address") {
            return Err(Error::Invalid(format!("{key:?} is no setting")));
        }
        self.change_settings(layer, |settings| {
            let mut servers = listed_servers(settings);
            let at = servers.iter().position(|s| s.address == address);
            match (value, at) {
                (Some(value), at) => {
                    let at = at.unwrap_or_else(|| {
                        servers.push(Server {
                            name: address.to_string(),
                            address: address.to_string(),
                            values: BTreeMap::new(),
                        });
                        servers.len() - 1
                    });
                    servers[at]
                        .values
                        .insert(key.to_string(), value.to_string());
                }
                (None, Some(at)) => {
                    let removed = servers[at].values.remove(key).is_some();
                    if removed && servers[at].values.is_empty() {
                        servers.remove(at);
                    }
                }
                (None, None) => {}
            }
            list_servers(settings, &servers);
        })
    }

    pub fn remove_server(&self, layer: Layer, address: &str) -> Result<(), Error> {
        self.change_settings(layer, |settings| {
            let mut servers = listed_servers(settings);
            servers.retain(|s| s.address != address);
            list_servers(settings, &servers);
        })
    }

    fn change_settings(
        &self,
        layer: Layer,
        change: impl FnOnce(&mut Mapping),
    ) -> Result<(), Error> {
        let path = self.settings_path(layer);
        let _held = self.hold(&path)?;
        let before = read_mapping(&path)?;
        let mut settings = before.clone();
        change(&mut settings);
        if settings == before {
            return Ok(());
        }
        write_mapping(&path, &settings)?;
        if let Layer::Project(root) = layer {
            stage(root, &path);
        }
        Ok(())
    }

    /// The data shared through Git, as it stands now.
    pub fn shared_data(&self, root: &Path) -> Result<SharedData, Error> {
        SharedData::parse(read_text(&self.project_dir(root).join(DATA_FILE))?)
    }

    /// Writes one key. `known` is what the caller has read; where the file has
    /// changed since, it is read again first.
    pub fn change_shared_data(
        &self,
        root: &Path,
        known: &mut SharedData,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), Error> {
        let path = self.project_dir(root).join(DATA_FILE);
        let _held = self.hold(&path)?;
        let before = read_text(&path)?;
        if before != known.text {
            *known = SharedData::parse(before.clone())?;
        }
        if !known.data.set(key, value, chrono::Utc::now()) {
            return Ok(());
        }
        let written = known
            .data
            .to_text()
            .and_then(|text| write_text(&path, &text).map(|()| text));
        match written {
            Ok(text) => known.text = text,
            Err(error) => {
                *known = SharedData::parse(before)?;
                return Err(error);
            }
        }
        stage(root, &path);
        Ok(())
    }

    /// The data of this machine: of one project, or without one the person's.
    pub fn local_data(&self, root: Option<&Path>) -> Result<BTreeMap<String, String>, Error> {
        read_values(&self.local_data_path(root)?)
    }

    pub fn change_local_data(
        &self,
        root: Option<&Path>,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), Error> {
        let path = self.local_data_path(root)?;
        let _held = self.hold(&path)?;
        let mut values = read_values(&path)?;
        let changed = match value {
            Some(value) => {
                values.insert(key.to_string(), value.to_string()).as_deref() != Some(value)
            }
            None => values.remove(key).is_some(),
        };
        if !changed {
            return Ok(());
        }
        let text = serde_yaml_ng::to_string(&values).map_err(|e| unwritable(&path, e))?;
        make_private_dir(&path)?;
        crate::util::private_file::write_private(&path, text.as_bytes())
            .map_err(|e| unwritable(&path, e))
    }

    fn local_data_path(&self, root: Option<&Path>) -> Result<PathBuf, Error> {
        let dir = self.state_dir()?;
        Ok(match root {
            Some(root) => dir
                .join("projects")
                .join(format!("{}.yaml", project_word(root))),
            None => dir.join(DATA_FILE),
        })
    }

    /// The plugin's own lock across the processes of this machine, within one
    /// project or for the person. `None` when it was not free in time.
    pub fn lock(
        &self,
        root: Option<&Path>,
        key: &str,
        wait: Duration,
    ) -> Result<Option<FileLock>, Error> {
        let scope = root.map(project_word).unwrap_or_default();
        self.lock_named(&format!("plugin\n{scope}\n{key}"), wait)
    }

    fn hold(&self, path: &Path) -> Result<FileLock, Error> {
        let place = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.lock_named(
            &format!("file\n{}", place.to_string_lossy()),
            file_lock::DEFAULT_WAIT,
        )?
        .ok_or_else(|| {
            Error::Unavailable(format!(
                "another process is writing {}; try again",
                path.display()
            ))
        })
    }

    fn lock_named(&self, name: &str, wait: Duration) -> Result<Option<FileLock>, Error> {
        let locks = self.state_dir()?.join("locks");
        let path = locks.join(format!("{}.lock", word(name)));
        make_private_dir(&path)?;
        match file_lock::exclusive(&path, wait) {
            Ok(lock) => Ok(Some(lock)),
            Err(LockError::Busy { .. }) => Ok(None),
            Err(e) => Err(Error::Failed(e.to_string())),
        }
    }

    fn state_dir(&self) -> Result<PathBuf, Error> {
        let base = crate::store::state_base_dir().ok_or_else(|| {
            Error::Unavailable("joy finds no place for the plugin's data: HOME is unset".into())
        })?;
        Ok(base.join("joy").join("plugins").join(&self.id))
    }
}

fn word(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Two checkouts of the same repository are two projects.
fn project_word(root: &Path) -> String {
    let place = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    word(&place.to_string_lossy())
}

fn stage(root: &Path, path: &Path) {
    if let Some(path) = path.strip_prefix(root).ok().and_then(Path::to_str) {
        crate::git_ops::auto_git_add(root, &[&path.replace('\\', "/")]);
    }
}

fn unreadable(path: &Path, error: impl std::fmt::Display) -> Error {
    Error::Failed(format!("{} cannot be read: {error}", path.display()))
}

fn unwritable(path: &Path, error: impl std::fmt::Display) -> Error {
    Error::Failed(format!("{} cannot be written: {error}", path.display()))
}

/// The text of a file, empty when there is none.
fn read_text(path: &Path) -> Result<String, Error> {
    match store_fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(unreadable(path, e)),
    }
}

fn write_text(path: &Path, text: &str) -> Result<(), Error> {
    crate::items::write_atomic(path, text.as_bytes()).map_err(|e| unwritable(path, e))
}

fn make_private_dir(path: &Path) -> Result<(), Error> {
    match path.parent() {
        Some(dir) => {
            crate::util::private_file::create_private_dir_all(dir).map_err(|e| unwritable(path, e))
        }
        None => Ok(()),
    }
}

fn read_mapping(path: &Path) -> Result<Mapping, Error> {
    let text = read_text(path)?;
    match serde_yaml_ng::from_str(&text) {
        Ok(Value::Mapping(mapping)) => Ok(mapping),
        Ok(Value::Null) => Ok(Mapping::new()),
        Ok(_) => Err(unreadable(path, "it holds no settings")),
        Err(e) => Err(unreadable(path, e)),
    }
}

fn write_mapping(path: &Path, settings: &Mapping) -> Result<(), Error> {
    let text = serde_yaml_ng::to_string(settings).map_err(|e| unwritable(path, e))?;
    write_text(path, &text)
}

fn read_values(path: &Path) -> Result<BTreeMap<String, String>, Error> {
    let text = read_text(path)?;
    if text.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_yaml_ng::from_str(&text).map_err(|e| unreadable(path, e))
}

/// A setting as the plugin reads it, also where a person wrote a number.
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn listed_servers(settings: &Mapping) -> Vec<Server> {
    let Some(Value::Sequence(list)) = settings.get(SERVERS) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|entry| {
            let mut values: BTreeMap<String, String> = entry
                .as_mapping()?
                .iter()
                .filter_map(|(key, value)| Some((key.as_str()?.to_string(), scalar(value)?)))
                .collect();
            let address = values.remove("address")?;
            Some(Server {
                name: values.remove("name").unwrap_or_else(|| address.clone()),
                address,
                values,
            })
        })
        .collect()
}

fn list_servers(settings: &mut Mapping, servers: &[Server]) {
    if servers.is_empty() {
        settings.remove(SERVERS);
        return;
    }
    let list = servers
        .iter()
        .map(|server| {
            let mut entry = Mapping::new();
            entry.insert(Value::from("name"), Value::from(server.name.as_str()));
            entry.insert(Value::from("address"), Value::from(server.address.as_str()));
            for (key, value) in &server.values {
                entry.insert(Value::from(key.as_str()), Value::from(value.as_str()));
            }
            Value::Mapping(entry)
        })
        .collect();
    settings.insert(Value::from(SERVERS), Value::Sequence(list));
}

#[cfg(test)]
mod tests;
