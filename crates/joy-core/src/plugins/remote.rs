// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What joy asks about a Git remote and about the repositories on a server.
//!
//! A host registers who answers with [`register`]. Without a registration, or
//! where no plugin handles an address, every lookup here finds nothing and the
//! caller goes on without.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use super::Error;
use crate::host::HostKind;

/// For whom and from where a question is asked.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Asking {
    /// The checkout, when there is one.
    pub root: Option<PathBuf>,
    pub host: HostKind,
    /// Whose sign-in counts, in the words of a host that serves several people:
    /// on the platform the id of the account there, never a member of the
    /// project. Which member that is, the host tells the plugin once it knows;
    /// while somebody signs in it does not. `None` is the person whose machine
    /// this is.
    pub person: Option<String>,
    /// The chosen account on the server, if there are several.
    pub account: Option<String>,
}

impl Asking {
    pub fn rootless() -> Self {
        Asking {
            root: None,
            host: crate::host::process_host(),
            person: None,
            account: None,
        }
    }

    pub fn in_project(root: impl Into<PathBuf>) -> Self {
        Asking {
            root: Some(root.into()),
            ..Self::rootless()
        }
    }

    pub fn with_host(mut self, host: HostKind) -> Self {
        self.host = host;
        self
    }

    pub fn for_person(mut self, person: impl Into<String>) -> Self {
        self.person = Some(person.into());
        self
    }

    pub fn with_account(mut self, account: Option<String>) -> Self {
        self.account = account;
        self
    }
}

/// What a credential is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Access {
    Read,
    #[default]
    Write,
    Create,
    Release,
}

/// Carries a secret, so its `Debug` prints none.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    pub username: String,
    pub secret: String,
    /// The server accepted this secret before.
    pub proven: bool,
    /// For how many seconds the answer may be reused.
    pub ttl_s: u32,
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credential")
            .field("username", &self.username)
            .field("proven", &self.proven)
            .field("ttl_s", &self.ttl_s)
            .finish_non_exhaustive()
    }
}

/// Why there is no credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// A stable word: `not-allowed`, `no-sign-in`, `no-access`,
    /// `needs-approval`, `not-allowed`, `busy`, `offline`, `unavailable` or `failed`.
    pub reason: String,
    pub message: String,
    pub next_step: Option<String>,
    /// For how many seconds the answer may be reused.
    pub ttl_s: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailAddress {
    pub address: String,
    pub primary: bool,
    pub verified: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Account {
    /// Never changes, unlike `login`.
    pub id: String,
    pub login: String,
    pub name: Option<String>,
    pub addresses: Vec<MailAddress>,
    /// What keeps the sign-in, as the plugin names it.
    pub held_by: Option<String>,
}

impl Account {
    /// The verified addresses, the primary one first.
    pub fn verified_addresses(&self) -> Vec<String> {
        let (primary, others): (Vec<_>, Vec<_>) = self
            .addresses
            .iter()
            .filter(|a| a.verified)
            .partition(|a| a.primary);
        primary
            .into_iter()
            .chain(others)
            .map(|a| a.address.clone())
            .collect()
    }
}

/// A server to offer where no project is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub title: String,
    pub notes: String,
}

/// One plugin that answers for Git remotes. `url` is a remote's address as joy
/// dials it, or `https://<server>` for a question about the server itself;
/// `server` is a server's address without a path.
///
/// Every call may block; only [`RemotePlugin::handles`] answers a known server
/// without the network and without the person's permission.
pub trait RemotePlugin: Send + Sync {
    /// The word `forge:` in the project names it by.
    fn id(&self) -> &str;
    fn display(&self) -> &str;

    fn handles(&self, url: &str, asking: &Asking) -> bool;

    /// The servers the plugin always knows, those in its settings, and those
    /// somebody is signed in to. Asks nobody for a permission.
    fn servers(&self, asking: &Asking) -> Vec<Server>;

    /// The accounts signed in on `server`.
    fn accounts(&self, server: &str, asking: &Asking) -> Result<Vec<Account>, Error>;

    /// `renew`: the server refused the last credential.
    fn credential(
        &self,
        url: &str,
        access: Access,
        renew: bool,
        asking: &Asking,
    ) -> Result<Credential, Refusal>;

    /// Where a person reads the repository in a browser; also its https
    /// address for Git.
    fn web_url(&self, url: &str, asking: &Asking) -> Option<String>;

    /// The account that acts at `url`.
    fn account(&self, url: &str, asking: &Asking) -> Result<Account, Error>;

    /// Those of `member_keys` that are addresses of the account acting at
    /// `url`, hidden ones included.
    fn own_keys(&self, url: &str, member_keys: &[String], asking: &Asking) -> Vec<String>;

    /// The login behind an address the server made up to hide the real one,
    /// `None` for every other address. Works without a remote.
    fn recognise_address(&self, address: &str, asking: &Asking) -> Option<String>;

    /// Answers the release's page. [`Error::Unavailable`] when the server has
    /// no releases.
    fn publish_release(
        &self,
        url: &str,
        release: &Release,
        asking: &Asking,
    ) -> Result<Option<String>, Error>;

    /// The same plugin's answers about repositories, when it has any.
    fn repositories(&self) -> Option<&dyn Repositories>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Repository {
    pub url: String,
    pub title: String,
    pub description: Option<String>,
    pub private: bool,
    /// The account may not write there.
    pub read_only: bool,
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Details {
    /// Whether the account sees the repository at all.
    pub visible: bool,
    pub writable: bool,
    pub default_branch: Option<String>,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Files {
    pub paths: Vec<String>,
    /// The list was cut off.
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    pub repositories: Vec<Repository>,
    /// What to pass as `page` to read on.
    pub next: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewRepository {
    pub name: String,
    /// `None` is the account's own namespace.
    pub owner: Option<String>,
    pub private: bool,
}

/// Why nothing was created.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{error}")]
pub struct CreateRefusal {
    pub error: Error,
    /// What the sign-in would have to be allowed, in the server's own words.
    pub needed: Vec<String>,
    /// What it is allowed.
    pub have: Vec<String>,
    /// Where a person changes that.
    pub url: Option<String>,
}

impl From<Error> for CreateRefusal {
    fn from(error: Error) -> Self {
        CreateRefusal {
            error,
            needed: Vec::new(),
            have: Vec::new(),
            url: None,
        }
    }
}

/// Repositories on a server, without cloning them.
pub trait Repositories: Send + Sync {
    fn inspect(&self, url: &str, asking: &Asking) -> Result<Details, Error>;

    /// A file of the default branch, `None` when it is not there.
    fn read_file(&self, url: &str, path: &str, asking: &Asking) -> Result<Option<String>, Error>;

    fn list_files(&self, url: &str, asking: &Asking) -> Result<Files, Error>;

    /// The branches nobody pushes to directly: names, or patterns with `*`.
    fn protected_branches(&self, url: &str, asking: &Asking) -> Result<Vec<String>, Error>;

    fn may_create(&self, server: &str, asking: &Asking) -> bool;

    fn search(
        &self,
        server: &str,
        query: Option<&str>,
        page: Option<&str>,
        asking: &Asking,
    ) -> Result<Page, Error>;

    fn create(
        &self,
        server: &str,
        new: &NewRepository,
        asking: &Asking,
    ) -> Result<Repository, CreateRefusal>;
}

/// The plugins a host has, in the order they are asked.
pub trait RemotePlugins: Send + Sync {
    /// Those that apply where `asking` comes from: a project can bring its own.
    fn list(&self, asking: &Asking) -> Vec<Arc<dyn RemotePlugin>>;

    /// Those the person has refused. They answer nothing but what they are and
    /// what they handle.
    fn refused(&self, _asking: &Asking) -> Vec<Arc<dyn RemotePlugin>> {
        Vec::new()
    }
}

static REGISTERED: RwLock<Option<Arc<dyn RemotePlugins>>> = RwLock::new(None);

/// Say who answers in this process. Called by each host when it starts; a later
/// call replaces the earlier one.
pub fn register(plugins: Arc<dyn RemotePlugins>) {
    *REGISTERED.write().unwrap_or_else(|e| e.into_inner()) = Some(plugins);
}

fn registered() -> Option<Arc<dyn RemotePlugins>> {
    REGISTERED.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn all(asking: &Asking) -> Vec<Arc<dyn RemotePlugin>> {
    registered()
        .map(|plugins| plugins.list(asking))
        .unwrap_or_default()
}

/// The plugins the person has refused.
pub fn refused(asking: &Asking) -> Vec<Arc<dyn RemotePlugin>> {
    registered()
        .map(|plugins| plugins.refused(asking))
        .unwrap_or_default()
}

pub fn by_id(id: &str, asking: &Asking) -> Option<Arc<dyn RemotePlugin>> {
    with_id(id, all(asking))
}

/// The plugin of that name, where the person has refused it.
pub fn refused_by_id(id: &str, asking: &Asking) -> Option<Arc<dyn RemotePlugin>> {
    with_id(id, refused(asking))
}

fn with_id(id: &str, plugins: Vec<Arc<dyn RemotePlugin>>) -> Option<Arc<dyn RemotePlugin>> {
    let id = id.trim();
    plugins
        .into_iter()
        .find(|plugin| plugin.id().eq_ignore_ascii_case(id))
}

/// Every plugin that handles `url`; the person chooses when there are several.
pub fn handling(url: &str, asking: &Asking) -> Vec<Arc<dyn RemotePlugin>> {
    all(asking)
        .into_iter()
        .filter(|plugin| plugin.handles(url, asking))
        .collect()
}

/// The plugin for a project and the remote it handles. `forge` is the project's
/// own word: a plugin's id decides, `none` means no plugin, and without one the
/// first plugin that handles a remote answers.
pub fn responsible(
    forge: Option<&str>,
    remotes: &[(String, String)],
    asking: &Asking,
) -> Option<(Arc<dyn RemotePlugin>, String)> {
    responsible_among(all(asking), forge, remotes, asking)
}

/// The plugin [`responsible`] would name if the person had not refused it.
pub fn refused_for(
    forge: Option<&str>,
    remotes: &[(String, String)],
    asking: &Asking,
) -> Option<Arc<dyn RemotePlugin>> {
    responsible_among(refused(asking), forge, remotes, asking).map(|(plugin, _)| plugin)
}

fn responsible_among(
    plugins: Vec<Arc<dyn RemotePlugin>>,
    forge: Option<&str>,
    remotes: &[(String, String)],
    asking: &Asking,
) -> Option<(Arc<dyn RemotePlugin>, String)> {
    let urls: Vec<String> = remotes
        .iter()
        .map(|(_, url)| crate::vcs::ssh_config::dialled_url(url))
        .collect();
    if let Some(id) = forge {
        let plugin = with_id(id, plugins)?;
        let handled = urls.iter().find(|url| plugin.handles(url, asking));
        let url = handled.or(urls.first())?.clone();
        return Some((plugin, url));
    }
    plugins.into_iter().find_map(|plugin| {
        let url = urls.iter().find(|url| plugin.handles(url, asking))?.clone();
        Some((plugin, url))
    })
}

#[cfg(test)]
mod tests;
