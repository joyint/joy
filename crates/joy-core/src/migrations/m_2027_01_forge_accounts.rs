// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The sign-ins and servers of joy 0.25 on this machine: `forge-tokens.json`,
//! the keychain entries of `joy-forge` and `forges.yaml`, into the accounts and
//! settings of the plugins `github`, `gitlab` and `gitea`. Delete this module,
//! its line in `migrations` and the calls of [`take_over`] when nobody updates
//! from that joy any more.
//!
//! The old sign-ins and `forges.yaml` stay as they are: an older joy may still
//! be here. Only one with a refresh token is removed, once the new one was
//! written and read back: of two that renew with it, one is signed out.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::plugins::files::{Layer, PluginFiles, Server};
use crate::plugins::Error;
use crate::store;
use crate::util::{file_lock, private_file};
use joy_model::forge_secrets::{ACCESS_TOKEN, EXPIRES_AT, REFRESH_TOKEN};

const DONE: &str = "done";
/// When what stayed behind is tried again.
const AGAIN_AFTER: Duration = Duration::from_secs(60 * 60);
const KNOWN: &[(&str, &str)] = &[
    ("github.com", "github"),
    ("gitlab.com", "gitlab"),
    ("codeberg.org", "gitea"),
];

/// The plugins' credentials as this host keeps them, and the system's keychain,
/// where joy 0.25 kept its own.
pub trait Secrets {
    fn get(&self, plugin: &str, address: &str, key: &str) -> Result<Option<String>, Error>;
    fn set(&self, plugin: &str, address: &str, key: &str, value: &str) -> Result<(), Error>;

    /// An error where the keychain did not answer.
    fn old(&self, service: &str, user: &str) -> Result<Option<String>, Error>;
    fn remove_old(&self, service: &str, user: &str) -> Result<(), Error>;
}

/// Takes over what an older joy left on this machine, once. Called by every
/// host with a person in front of it, before a plugin is asked anything. What
/// could not be taken over stays where it is and is logged.
pub fn take_over(secrets: &dyn Secrets) {
    if let Err(error) = take_over_once(secrets) {
        tracing::warn!(%error, "the sign-ins of an older joy were not taken over");
    }
}

fn take_over_once(secrets: &dyn Secrets) -> Result<(), Error> {
    let Some(marker) = store::state_base_dir().map(|dir| {
        dir.join("joy")
            .join("plugins")
            .join("forge-accounts-2027-01")
    }) else {
        return Ok(());
    };
    if !is_due(&marker) {
        return Ok(());
    }
    if let Some(dir) = marker.parent() {
        private_file::create_private_dir_all(dir).map_err(|e| unwritable(&marker, &e))?;
    }
    let _held = file_lock::exclusive(&marker.with_extension("lock"), file_lock::DEFAULT_WAIT)
        .map_err(|e| Error::Failed(e.to_string()))?;
    if !is_due(&marker) {
        return Ok(());
    }

    let dirs = old_config_dirs();
    let instances = instances(&dirs);
    take_over_servers(&instances)?;
    take_over_ca(&instances)?;
    let file = dirs
        .iter()
        .map(|dir| dir.join("forge-tokens.json"))
        .find(|path| path.is_file());
    let mut complete = true;
    for (host, noted) in hosts(&instances, file.as_deref()) {
        let taken = take_over_host(&host, &instances, file.as_deref(), secrets);
        if let Err(error) = taken {
            tracing::warn!(%host, %error, "a sign-in of an older joy waits for the next try");
            complete &= !noted;
        }
    }
    let word = match complete {
        true => DONE.to_string(),
        false => now().to_string(),
    };
    private_file::write_private(&marker, word.as_bytes()).map_err(|e| unwritable(&marker, &e))
}

fn is_due(marker: &Path) -> bool {
    let word = std::fs::read_to_string(marker).unwrap_or_default();
    match word.trim() {
        DONE => false,
        tried => tried
            .parse::<u64>()
            .map_or(true, |at| now().saturating_sub(at) >= AGAIN_AFTER.as_secs()),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn unwritable(path: &Path, error: &dyn std::fmt::Display) -> Error {
    Error::Failed(format!("{} cannot be written: {error}", path.display()))
}

/// The directories joy 0.25 looked in, in its order.
fn old_config_dirs() -> Vec<PathBuf> {
    let dir = |name: &str| std::env::var_os(name).filter(|dir| !dir.is_empty());
    let mut dirs: Vec<PathBuf> = Vec::new();
    dirs.extend(dir("XDG_CONFIG_HOME").map(|dir| PathBuf::from(dir).join("joy")));
    if let Some(home) = dir("HOME").map(PathBuf::from) {
        dirs.push(home.join(".config/joy"));
        if cfg!(target_os = "macos") {
            dirs.push(home.join("Library/Application Support/joy"));
        }
    }
    if cfg!(windows) {
        dirs.extend(dir("APPDATA").map(|dir| PathBuf::from(dir).join("joy")));
    }
    let mut seen = BTreeSet::new();
    dirs.retain(|dir| seen.insert(dir.clone()));
    dirs
}

/// An entry of `forges.yaml`.
#[derive(Debug, Clone, Default, Deserialize)]
struct Instance {
    host: String,
    kind: String,
    api_base: Option<String>,
    web_base: Option<String>,
    client_id: Option<String>,
    device_endpoint: Option<String>,
    auth_endpoint: Option<String>,
    token_endpoint: Option<String>,
    scopes: Option<String>,
    ca_bundle: Option<String>,
    ca_dir: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Instances {
    Bare(Vec<Instance>),
    Keyed { forges: Vec<Instance> },
}

/// Every server of every `forges.yaml`; the first entry for a host counts.
fn instances(dirs: &[PathBuf]) -> Vec<Instance> {
    let mut found: Vec<Instance> = Vec::new();
    for path in dirs.iter().map(|dir| dir.join("forges.yaml")) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let entries = match serde_yaml_ng::from_str(&text) {
            Ok(Instances::Bare(entries) | Instances::Keyed { forges: entries }) => entries,
            Err(error) => {
                tracing::warn!(file = %path.display(), %error, "forges.yaml could not be read");
                continue;
            }
        };
        for mut entry in entries {
            entry.host = entry.host.trim().to_ascii_lowercase();
            entry.kind = entry.kind.trim().to_ascii_lowercase();
            if !entry.host.is_empty() && !found.iter().any(|known| known.host == entry.host) {
                found.push(entry);
            }
        }
    }
    found
}

impl Instance {
    fn address(&self) -> String {
        let named = self.web_base.as_deref().map(str::trim);
        match named.filter(|base| base.contains("://")) {
            Some(base) => base.trim_end_matches('/').to_string(),
            None => format!("https://{}", self.host),
        }
    }

    fn values(&self) -> BTreeMap<String, String> {
        [
            ("client-id", &self.client_id),
            ("scopes", &self.scopes),
            ("api-address", &self.api_base),
            ("authorize-address", &self.auth_endpoint),
            ("token-address", &self.token_endpoint),
            ("device-address", &self.device_endpoint),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_string(), value.as_ref()?.trim().to_string())))
        .filter(|(_, value)| !value.is_empty())
        .collect()
    }
}

fn is_plugin(id: &str) -> bool {
    KNOWN.iter().any(|(_, plugin)| *plugin == id)
}

fn take_over_servers(instances: &[Instance]) -> Result<(), Error> {
    for instance in instances {
        if !is_plugin(&instance.kind) {
            tracing::warn!(host = %instance.host, kind = %instance.kind, "no plugin for this server");
            continue;
        }
        let server = Server {
            name: instance.host.clone(),
            address: instance.address(),
            values: instance.values(),
        };
        let known = KNOWN.iter().any(|(host, _)| *host == instance.host);
        let files = PluginFiles::new(&instance.kind)?;
        let there = files.servers_in(Layer::Person);
        let listed = there.iter().any(|one| one.address == server.address);
        if !listed && !(known && server.values.is_empty()) {
            files.change_server(Layer::Person, &server)?;
        }
    }
    Ok(())
}

/// Writes the certificate locations into the person's config, which keeps its
/// own where it has one.
fn take_over_ca(instances: &[Instance]) -> Result<(), Error> {
    let first = |value: fn(&Instance) -> &Option<String>| {
        instances
            .iter()
            .filter_map(|instance| value(instance).clone())
            .find(|path| !path.trim().is_empty())
    };
    let ca = crate::model::config::CaConfig {
        bundle: first(|instance| &instance.ca_bundle),
        directory: first(|instance| &instance.ca_dir),
    };
    if ca == Default::default() {
        return Ok(());
    }
    let path = store::global_config_path();
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    if text.lines().any(|line| line.starts_with("ca:")) {
        return Ok(());
    }
    let section = serde_yaml_ng::to_string(&BTreeMap::from([("ca", ca)]))
        .map_err(|e| unwritable(&path, &e))?;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&section);
    crate::items::write_atomic(&path, text.as_bytes()).map_err(|e| unwritable(&path, &e))
}

/// The hosts somebody may be signed in to, each with whether an older joy has
/// noted it here. The keychain cannot be listed, so it is asked for the
/// well-known ones too; where those are not found, nothing waits for them.
fn hosts(instances: &[Instance], file: Option<&Path>) -> BTreeMap<String, bool> {
    let mut hosts: BTreeSet<String> = instances.iter().map(|one| one.host.clone()).collect();
    if let Some(Ok(document)) = file.map(read_document) {
        hosts.extend(names(&document["hosts"]));
    }
    if let Ok(dir) = crate::auth::session::app_state_dir() {
        let noted = |file: &str| read_document(&dir.join(file)).unwrap_or_default();
        let contacts = noted("forge-state.json");
        hosts.extend(names(&contacts["hosts"]));
        hosts.extend(names(&contacts["tokens"]));
        hosts.extend(
            names(&noted("forge-logins.json"))
                .iter()
                .filter_map(|remote| Some(remote.split_once('/')?.0.to_string())),
        );
    }
    let mut all: BTreeMap<String, bool> = hosts.into_iter().map(|host| (host, true)).collect();
    for (host, _) in KNOWN {
        all.entry(host.to_string()).or_insert(false);
    }
    all
}

fn names(value: &Value) -> Vec<String> {
    let fields = value.as_object().into_iter().flatten();
    fields.map(|(name, _)| name.clone()).collect()
}

fn read_document(path: &Path) -> Result<Value, Error> {
    let broken = |e: &dyn std::fmt::Display| {
        Error::Failed(format!("{} cannot be read: {e}", path.display()))
    };
    let text = std::fs::read_to_string(path).map_err(|e| broken(&e))?;
    serde_json::from_str(&text).map_err(|e| broken(&e))
}

/// A sign-in as joy 0.25 kept it.
#[derive(Clone, Default, Deserialize)]
struct Record {
    token: String,
    login: Option<String>,
    user_id: Option<String>,
    #[serde(default)]
    scopes: String,
    expires_at: Option<String>,
    refresh_token: Option<String>,
    token_endpoint: Option<String>,
    client_id: Option<String>,
}

/// Where a record was found.
#[derive(Clone, PartialEq, Eq)]
enum Place {
    File(String),
    Keychain(String),
}

/// An account as the plugins keep it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    id: String,
    #[serde(default)]
    login: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
    #[serde(flatten)]
    other: Map<String, Value>,
}

fn take_over_host(
    host: &str,
    instances: &[Instance],
    file: Option<&Path>,
    secrets: &dyn Secrets,
) -> Result<(), Error> {
    let (mut found, answered) = match from_keychain(host, secrets) {
        Ok(found) => (found, Ok(())),
        Err(error) => (Vec::new(), Err(error)),
    };
    if let Some(file) = file.filter(|file| file.is_file()) {
        found.extend(from_file(host, file)?);
    }
    if found.is_empty() {
        return answered;
    }
    let instance = instances.iter().find(|instance| instance.host == host);
    let Some(plugin) = plugin_for(host, instance, &found) else {
        tracing::warn!(%host, "what kind of server this is stays unknown; sign in there again");
        return answered;
    };
    let address = instance.map_or_else(|| format!("https://{host}"), Instance::address);
    let files = PluginFiles::new(plugin)?;
    let key = format!("accounts {address}");
    let _held = files
        .lock(None, &key, file_lock::DEFAULT_WAIT)?
        .ok_or_else(|| Error::Unavailable(format!("the accounts of {host} are in use")))?;
    let mut accounts: Vec<Kept> = files
        .local_data(None)?
        .get(&key)
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    // The first account can do without its id, the others go by their login
    // until the server was asked.
    found.sort_by_key(|(_, record)| record.user_id.is_some());
    let mut left = false;
    for (place, record) in found {
        let login = record.login.clone().unwrap_or_default();
        let stays = record
            .refresh_token
            .as_deref()
            .is_none_or(|token| token.is_empty());
        let id = match record.user_id.clone().unwrap_or_default() {
            id if id.is_empty() && !accounts.is_empty() => login.clone(),
            id => id,
        };
        let known = accounts
            .iter()
            .any(|kept| kept.id == id || (!login.is_empty() && kept.login == login));
        if !known && id.is_empty() && !accounts.is_empty() {
            tracing::warn!(%host, %login, "this account has no name; sign in with it again");
            left = true;
            continue;
        }
        if !known {
            write(secrets, plugin, &address, accounts.is_empty(), &id, &record)?;
            accounts.push(Kept {
                id,
                login,
                scopes: record
                    .scopes
                    .split([' ', ','])
                    .filter(|scope| !scope.is_empty())
                    .map(str::to_string)
                    .collect(),
                client_id: record.client_id,
                other: Map::new(),
            });
            let text =
                serde_json::to_string(&accounts).map_err(|e| Error::Failed(e.to_string()))?;
            files.change_local_data(None, &key, Some(&text))?;
        }
        if stays {
            left = true;
            continue;
        }
        match (&place, file) {
            (Place::File(login), Some(file)) => forget_in_file(file, host, login)?,
            (Place::Keychain(user), _) => secrets.remove_old(SERVICE, user)?,
            (Place::File(_), None) => {}
        }
    }
    if !left {
        secrets.remove_old(INDEX, host)?;
    }
    answered
}

/// Keeps the tokens under the plugin's keys and reads them back.
fn write(
    secrets: &dyn Secrets,
    plugin: &str,
    address: &str,
    first: bool,
    id: &str,
    record: &Record,
) -> Result<(), Error> {
    let values = [
        (REFRESH_TOKEN, record.refresh_token.as_deref()),
        (ACCESS_TOKEN, Some(record.token.as_str())),
        (EXPIRES_AT, record.expires_at.as_deref()),
    ];
    for (name, value) in values {
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            continue;
        };
        let key = match first {
            true => name.to_string(),
            false => format!("{name} {id}"),
        };
        secrets.set(plugin, address, &key, value)?;
        if secrets.get(plugin, address, &key)?.as_deref() != Some(value) {
            return Err(Error::Failed(format!(
                "the sign-in to {address} could not be kept in its new place"
            )));
        }
    }
    Ok(())
}

fn plugin_for(
    host: &str,
    instance: Option<&Instance>,
    found: &[(Place, Record)],
) -> Option<&'static str> {
    let named = |id: &str| KNOWN.iter().map(|(_, id)| *id).find(|known| *known == id);
    if let Some(plugin) = instance.and_then(|instance| named(&instance.kind)) {
        return Some(plugin);
    }
    let known = KNOWN
        .iter()
        .find(|(known, _)| host == *known || host.ends_with(&format!(".{known}")));
    if let Some((_, plugin)) = known {
        return Some(plugin);
    }
    found.iter().find_map(|(_, record)| plugin_of(record))
}

/// The kind of server a sign-in looks like.
fn plugin_of(record: &Record) -> Option<&'static str> {
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| record.token.starts_with(p));
    let has = |wanted: &[&str]| {
        record
            .scopes
            .split([' ', ','])
            .any(|scope| wanted.contains(&scope))
    };
    let endpoint = record.token_endpoint.as_deref().unwrap_or_default();
    if starts(&["ghp_", "gho_", "ghu_", "github_pat_"]) {
        Some("github")
    } else if starts(&["glpat-", "gloas-"]) || endpoint.ends_with("/oauth/token") {
        Some("gitlab")
    } else if has(&["repo", "public_repo", "user:email", "workflow"]) {
        Some("github")
    } else if has(&["api", "read_api", "read_repository", "write_repository"]) {
        Some("gitlab")
    } else if has(&["read:repository", "write:repository", "write:user"]) {
        Some("gitea")
    } else {
        None
    }
}

fn from_file(host: &str, file: &Path) -> Result<Vec<(Place, Record)>, Error> {
    let document = read_document(file)?;
    let logins = document["hosts"][host].as_object().into_iter().flatten();
    Ok(logins
        .filter_map(|(login, record)| {
            let record: Record = serde_json::from_value(record.clone()).ok()?;
            Some((Place::File(login.clone()), named(record, login)))
        })
        .collect())
}

/// The login an entry was kept under, where the record itself names none.
fn named(mut record: Record, login: &str) -> Record {
    if record.login.is_none() && !login.is_empty() {
        record.login = Some(login.to_string());
    }
    record
}

fn forget_in_file(file: &Path, host: &str, login: &str) -> Result<(), Error> {
    let mut lock = file.as_os_str().to_os_string();
    lock.push(".lock");
    let _held = file_lock::exclusive(Path::new(&lock), file_lock::DEFAULT_WAIT)
        .map_err(|e| Error::Failed(e.to_string()))?;
    let mut document = read_document(file)?;
    let Some(hosts) = document.get_mut("hosts").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    if let Some(logins) = hosts.get_mut(host).and_then(Value::as_object_mut) {
        logins.remove(login);
        if logins.is_empty() {
            hosts.remove(host);
        }
    }
    let done = match hosts.is_empty() {
        true => std::fs::remove_file(file),
        false => private_file::write_private(file, document.to_string().as_bytes()),
    };
    done.map_err(|e| unwritable(file, &e))
}

const SERVICE: &str = "joy-forge";
const INDEX: &str = "joy-forge.logins";

fn from_keychain(host: &str, secrets: &dyn Secrets) -> Result<Vec<(Place, Record)>, Error> {
    let logins: Vec<String> = secrets
        .old(INDEX, host)?
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut found = Vec::new();
    for login in std::iter::once(String::new()).chain(logins) {
        let user = match login.as_str() {
            "" => host.to_string(),
            login => format!("{host}|{login}"),
        };
        let text = secrets.old(SERVICE, &user)?;
        let record = text.and_then(|text| serde_json::from_str::<Record>(&text).ok());
        found.extend(record.map(|record| (Place::Keychain(user), named(record, &login))));
    }
    Ok(found)
}

#[cfg(test)]
mod tests;
