// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The credential resolver. For one operation it answers, in order:
//!
//! 1. Which transport carries the credential? A configured ssh remote's
//!    candidates come first; the https twin follows from "no working local ssh
//!    credential", never from "a token exists". A host whose memory says
//!    `ssh-worked` never goes to the twin.
//! 2. What is the twin's address? The connector's `web-url` first, the engine's
//!    table for github.com, gitlab.com and codeberg.org as fallback; four
//!    conditions refuse the twin.
//! 3. Which credential rides on it? A forge token asked from the connector per
//!    host and cached with a TTL, so a 1 Hz chat poll spawns no connector per
//!    contact.
//!
//! It never writes into `.git/config`. The transport that authenticated and the
//! credential source go into `<app_state_dir>/forge-state.json` (mode 0600).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::contact::{ContactDirection, Transport};
use super::forge::ForgeKind;
use crate::host::HostKind;

/// What joy learnt about a host's ssh transport. Each state has its own
/// consequence for the next operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransportState {
    /// An ssh contact to this host authenticated. Such a host never
    /// goes to the twin, whatever tokens exist.
    SshWorked,
    /// joy established BEFORE a contact that this machine has no usable
    /// ssh credential for the host: no agent or no identity in it, and
    /// no key file that survived pre-validation.
    NoSshCredential,
    /// An ssh contact failed with an authentication class failure
    /// (`class == Ssh` with `code == Auth`).
    SshFailed,
}

impl TransportState {
    /// The word the state file carries.
    pub fn as_str(self) -> &'static str {
        match self {
            TransportState::SshWorked => "ssh-worked",
            TransportState::NoSshCredential => "no-ssh-credential",
            TransportState::SshFailed => "ssh-failed",
        }
    }

    fn wants_twin(self) -> bool {
        matches!(
            self,
            TransportState::NoSshCredential | TransportState::SshFailed
        )
    }
}

/// The ssh facts an entry was written under. `no-ssh-credential` is dropped
/// when one of them changes: `SSH_AUTH_SOCK` appears, an agent identity
/// appears, or a candidate key file's mtime changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshSignals {
    /// The socket `SSH_AUTH_SOCK` named, or the one the host's
    /// `IdentityAgent` names. `None` is "no agent was pointed at".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_socket: Option<String>,
    #[serde(default)]
    pub agent_identities: u32,
    /// The modification time of every key file joy would consider for
    /// this host, by path. A file that is not there carries 0, so a key
    /// that APPEARS changes the map too.
    #[serde(default)]
    pub keys: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostMemory {
    pub state: TransportState,
    /// When the row was written, in seconds since the epoch; the TTL counts
    /// from here.
    #[serde(default)]
    pub at: u64,
    /// The transport that authenticated: `ssh` or `https`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// The credential source that answered: `agent`, `key`, `helper` or
    /// `token`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// The user name the token was sent under, remembered per host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
    #[serde(default)]
    pub signals: SshSignals,
}

impl HostMemory {
    pub fn new(state: TransportState) -> HostMemory {
        HostMemory {
            state,
            at: unix_now(),
            transport: None,
            credential: None,
            shape: None,
            signals: SshSignals::default(),
        }
    }

    pub fn with_credential(mut self, transport: Transport, credential: &str) -> HostMemory {
        self.transport = Some(match transport {
            Transport::Ssh => "ssh".to_string(),
            Transport::Https => "https".to_string(),
            Transport::Local => "local".to_string(),
        });
        self.credential = Some(credential.to_string());
        self
    }

    pub fn with_signals(mut self, signals: SshSignals) -> HostMemory {
        self.signals = signals;
        self
    }

    /// Whether the row is still inside the 24 hour TTL.
    pub fn fresh(&self, now: u64) -> bool {
        now.saturating_sub(self.at) < MEMORY_TTL.as_secs()
    }

    /// The sentence a surface may show for which credential joy used here. It
    /// names no secret, only its source.
    pub fn sentence(&self, host: &str) -> String {
        let credential = match self.credential.as_deref() {
            Some("token") => "the access token from your forge sign in",
            Some("helper") => "the credential from your credential helper",
            Some("agent") => "an identity from your ssh agent",
            Some("key") => "one of your ssh key files",
            _ => "no credential",
        };
        let transport = match self.transport.as_deref() {
            Some("https") => "https",
            Some("ssh") => "ssh",
            _ => "the configured remote",
        };
        format!("joy reached {host} over {transport} with {credential}")
    }
}

pub const MEMORY_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// The name of joy's own state file inside `app_state_dir()`.
pub const STATE_FILE: &str = "forge-state.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StateFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    hosts: BTreeMap<String, HostMemory>,
    /// What a credential has already achieved on a host, kept apart from the
    /// transport memory: the transport rows are dropped when an agent appears
    /// or a key file changes, which says nothing about a token.
    #[serde(default)]
    tokens: BTreeMap<String, TokenMemory>,
}

/// Who proved that a token for this host is good for something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenProof {
    /// A credentialed contact to the host succeeded: the forge served
    /// joy something with the credential joy presented.
    Contact,
    /// The connector answered a token it had validated itself: an entry
    /// of its own vault, which nothing enters without `identity`, or a
    /// login the probe chose by asking the forge with it.
    Connector,
}

impl TokenProof {
    /// The word the state file carries.
    pub fn as_str(self) -> &'static str {
        match self {
            TokenProof::Contact => "contact",
            TokenProof::Connector => "connector",
        }
    }
}

/// One host's answer to "has a credential ever authenticated here". It
/// separates a 404 "no such repository" from a 404 "your organisation has not
/// approved Joy", and must survive the process: a one shot CLI command makes
/// ONE contact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenMemory {
    /// When it was written, in seconds since the epoch.
    #[serde(default)]
    pub at: u64,
    /// `contact` or `connector`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
}

static STATE_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Put the transport memory somewhere else than `app_state_dir()`; for hosts
/// that know better and for tests, which must not write into the person's state
/// directory. `None` restores the default; it does not switch the memory off.
pub fn set_state_file(path: Option<PathBuf>) {
    *STATE_PATH.lock().unwrap_or_else(|e| e.into_inner()) = path;
}

/// Where the transport memory lives: `<app_state_dir>/forge-state.json`,
/// or wherever [`set_state_file`] pointed it.
pub fn state_file() -> Option<PathBuf> {
    if let Some(override_path) = STATE_PATH.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Some(override_path);
    }
    crate::auth::session::app_state_dir()
        .ok()
        .map(|dir| dir.join(STATE_FILE))
}

fn read_state(path: &Path) -> StateFile {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<StateFile>(&text).ok())
        .unwrap_or_default()
}

/// Write the file at mode 0600. Best effort: a state directory
/// that cannot be written costs a memory row, never the operation.
fn write_state(path: &Path, state: &StateFile) {
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let Ok(json) = serde_json::to_string_pretty(state) else {
        return;
    };
    if write_private(path, json.as_bytes()).is_err() {
        tracing::debug!(path = %path.display(), "the forge state file could not be written");
    }
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    // A file that already existed keeps its old mode, so the mode above
    // is only the CREATE mode; this is the one that holds either way.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    file.flush()
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

/// The lock beside the state file: two joy processes on one machine read,
/// change and write the same rows, and the loser would drop the winner's row. A
/// lock that cannot be had costs the row, never the operation
/// ([`crate::util::file_lock`]).
fn with_state<T>(work: impl FnOnce(&Path, &mut StateFile) -> T) -> Option<T> {
    let path = state_file()?;
    let lock_path = path.with_extension("json.lock");
    let _lock = crate::util::file_lock::exclusive(&lock_path, Duration::from_millis(500)).ok();
    let mut state = read_state(&path);
    Some(work(&path, &mut state))
}

/// What joy remembers about this host, if the row is still fresh. An
/// expired row is not read and not deleted: the next write replaces it.
pub fn recall(host: &str) -> Option<HostMemory> {
    let host = host.to_ascii_lowercase();
    let path = state_file()?;
    let state = read_state(&path);
    state
        .hosts
        .get(&host)
        .filter(|memory| memory.fresh(unix_now()))
        .cloned()
}

pub fn remember(host: &str, memory: HostMemory) {
    if host.is_empty() {
        return;
    }
    let host = host.to_ascii_lowercase();
    with_state(|path, state| {
        state.version = 1;
        state.hosts.insert(host, memory);
        write_state(path, state);
    });
}

/// Drop this host's row, because one of the facts it was written under
/// changed.
pub fn forget(host: &str) {
    let host = host.to_ascii_lowercase();
    with_state(|path, state| {
        if state.hosts.remove(&host).is_some() {
            write_state(path, state);
        }
    });
}

/// Remember that a credential authenticated on this host (the 403 and 404
/// rows). Best effort: an unwritable state directory costs the row, never the
/// operation. Only the fact is written: no token, login or scope.
pub fn note_token_worked(host: &str, proof: TokenProof) {
    if host.is_empty() {
        return;
    }
    let host = host.to_ascii_lowercase();
    with_state(|path, state| {
        state.version = 1;
        state.tokens.insert(
            host,
            TokenMemory {
                at: unix_now(),
                proof: Some(proof.as_str().to_string()),
            },
        );
        write_state(path, state);
    });
}

/// Whether a credential has authenticated on this host inside the TTL,
/// as recorded by THIS process or by any other one on this machine.
pub fn token_worked(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let Some(path) = state_file() else {
        return false;
    };
    let now = unix_now();
    read_state(&path)
        .tokens
        .get(&host)
        .is_some_and(|memory| now.saturating_sub(memory.at) < MEMORY_TTL.as_secs())
}

/// Take that fact back: on logout and in tests.
pub fn forget_token(host: &str) {
    let host = host.to_ascii_lowercase();
    with_state(|path, state| {
        if state.tokens.remove(&host).is_some() {
            write_state(path, state);
        }
    });
}

/// The sentence for "which credential did joy use for this host", from
/// the memory of the last contact that authenticated.
pub fn used(host: &str) -> Option<String> {
    let memory = recall(host)?;
    memory.credential.as_ref()?;
    Some(memory.sentence(host))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// What this machine can offer a host over ssh, established BEFORE the
/// contact. `candidates` is the length of the chain: zero is
/// "no usable ssh credential", which is trigger (a).
#[derive(Debug, Clone, Default)]
pub struct SshProbe {
    pub candidates: usize,
    pub signals: SshSignals,
    /// Why each missing candidate is missing, in the person's words.
    pub notes: Vec<String>,
}

impl SshProbe {
    /// A probe that found nothing, for the callers that need one
    /// without touching the machine.
    pub fn empty() -> SshProbe {
        SshProbe::default()
    }

    pub fn usable(&self) -> bool {
        self.candidates > 0
    }
}

/// Ask the machine what it holds for `host`, without contacting the
/// forge: the agent probe and the key file pre-validation, plus
/// the facts the answer is invalidated by.
pub fn probe_ssh(host: &str, configured: Option<&str>, kind: HostKind) -> SshProbe {
    let settings = super::ssh_config::for_contact(host, configured);
    // The agent variable is pointed at this host's `IdentityAgent` for
    // as long as the probe lasts, exactly as a contact does it, so the
    // probe reads the agent the contact would read.
    let _scope = super::ssh_config::AgentScope::apply(&settings);
    let agent = super::ssh_auth::probe_agent();
    let url_user = configured
        .and_then(super::remote_url::RemoteUrl::parse)
        .and_then(|parsed| parsed.user);
    let chain = super::ssh_auth::chain_for(
        host,
        url_user.as_deref(),
        &settings,
        kind,
        &agent,
        cfg!(windows),
    );
    let mut keys = BTreeMap::new();
    for path in super::ssh_auth::identity_files(&settings) {
        keys.insert(path.display().to_string(), mtime_of(&path));
    }
    let (agent_socket, agent_identities) = match &agent {
        super::ssh_auth::Agent::Missing => (None, 0),
        super::ssh_auth::Agent::Unreachable { socket, .. }
        | super::ssh_auth::Agent::Empty { socket } => (Some(socket.clone()), 0),
        super::ssh_auth::Agent::Ready { socket, identities } => (Some(socket.clone()), *identities),
    };
    SshProbe {
        candidates: chain.candidates.len(),
        signals: SshSignals {
            agent_socket,
            agent_identities,
            keys,
        },
        notes: chain.notes,
    }
}

fn mtime_of(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Why a remote has no https twin. Each one falls back to the
/// configured remote and says so ("Refusal conditions").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwinRefusal {
    /// No connector claims the host and it is not one of the three the
    /// engine's own table knows.
    UnknownHost,
    /// Fewer than two path segments: there is no `owner/repo` to build
    /// a web address from.
    ShortPath,
    /// The host has no dot, so it is a local alias and not a forge
    /// address.
    NotAHostName,
    /// No connector claims the host and it is not in the engine's table.
    /// [`TwinRefusal::NoWebBase`] follows below.
    NoWebBase,
    /// An `insteadOf` or `pushInsteadOf` rule matches the twin.
    /// `git_remote_create_anonymous` applies those rules (remote.c:237-256) and
    /// git2 0.21 does not bind `git_remote_create_with_opts` or
    /// `GIT_REMOTE_CREATE_SKIP_INSTEADOF`, so joy predicts the rule.
    InsteadOf { rewritten: String },
}

impl TwinRefusal {
    pub fn sentence(&self, host: &str) -> String {
        match self {
            TwinRefusal::UnknownHost => format!(
                "no forge connector claims {host} and joy's own table does not know it, so there is no https address to try"
            ),
            TwinRefusal::ShortPath => format!(
                "the remote on {host} names no owner and repository, so joy cannot build its https address"
            ),
            TwinRefusal::NotAHostName => {
                format!("{host} is not a forge host name, so joy built no https address for it")
            }
            TwinRefusal::NoWebBase => format!(
                "the forge connector that claims {host} did not name its https address, so joy has no https address to try"
            ),
            TwinRefusal::InsteadOf { rewritten } => format!(
                "your git config rewrites the https address of {host} to {rewritten}, so joy stays on the remote you configured"
            ),
        }
    }
}

/// The engine's own table: github.com, gitlab.com, codeberg.org.
/// `ssh.github.com` is github.com and `altssh.gitlab.com` is gitlab.com.
fn table_host(host: &str) -> Option<&'static str> {
    match host.trim().to_ascii_lowercase().as_str() {
        "github.com" | "ssh.github.com" => Some("github.com"),
        "gitlab.com" | "altssh.gitlab.com" => Some("gitlab.com"),
        "codeberg.org" => Some("codeberg.org"),
        _ => None,
    }
}

/// The https twin from the engine's table alone, with the refusals that need no
/// connector. The parse mirrors `git_net_url_parse_standard_or_scp`: the scp
/// form yields a path without a leading slash, `ssh://` one with it, and
/// `[git@host:2222]:owner/repo.git` keeps the port out of the host. No name
/// lookup: a twin exists only for a host the table names or a connector
/// claimed.
pub fn twin_from_table(url: &str) -> Result<String, TwinRefusal> {
    let parsed = super::remote_url::RemoteUrl::parse(url).ok_or(TwinRefusal::NotAHostName)?;
    let host = parsed.host.as_str();
    if !host.contains('.') {
        return Err(TwinRefusal::NotAHostName);
    }
    let web = table_host(host).ok_or(TwinRefusal::UnknownHost)?;
    let path = twin_path(&parsed.path)?;
    Ok(format!("https://{web}/{path}"))
}

/// The `owner/repo` part of a twin, refused when there are fewer than
/// two segments.
fn twin_path(path: &str) -> Result<String, TwinRefusal> {
    let path = path.trim_start_matches('/').trim_end_matches('/');
    if path.split('/').filter(|s| !s.is_empty()).count() < 2 {
        return Err(TwinRefusal::ShortPath);
    }
    Ok(path.to_string())
}

/// The URL an `insteadOf` (fetch) or `pushInsteadOf` (push) rule rewrites `url`
/// to, `None` when none matches. libgit2's longest prefix rule
/// (remote.c:3079-3140): the entry whose VALUE is the longest prefix of the URL
/// wins; the replacement is the middle of `url.<replacement>.insteadof`. On
/// push, `pushInsteadOf` is tried first, then `insteadOf`.
pub fn insteadof_rewrite(
    config: &git2::Config,
    url: &str,
    direction: ContactDirection,
) -> Option<String> {
    // libgit2's two patterns with ESCAPED dots: an unescaped `url.*.insteadof`
    // also matches `url.<x>.pushinsteadof` (remote.c:3096-3102).
    let globs: &[&str] = match direction {
        ContactDirection::Push => &[r"url\..*\.pushinsteadof", r"url\..*\.insteadof"],
        ContactDirection::Fetch => &[r"url\..*\.insteadof"],
    };
    for glob in globs {
        if let Some(rewritten) = longest_prefix(config, glob, url) {
            return Some(rewritten);
        }
    }
    None
}

fn longest_prefix(config: &git2::Config, glob: &str, url: &str) -> Option<String> {
    let entries = config.entries(Some(glob)).ok()?;
    let mut best: Option<(usize, String)> = None;
    let _ = entries.for_each(|entry| {
        let Ok(prefix) = entry.value() else {
            return;
        };
        if prefix.is_empty() || !url.starts_with(prefix) {
            return;
        }
        if best.as_ref().is_some_and(|(len, _)| prefix.len() <= *len) {
            return;
        }
        // `url.<replacement>.insteadof`: the replacement is everything
        // between the first and the last dot, and the name libgit2
        // reports is already lowercased.
        let Ok(name) = std::str::from_utf8(entry.name_bytes()) else {
            return;
        };
        let Some(rest) = name.strip_prefix("url.") else {
            return;
        };
        let Some((replacement, _)) = rest.rsplit_once('.') else {
            return;
        };
        best = Some((
            prefix.len(),
            format!("{replacement}{}", &url[prefix.len()..]),
        ));
    });
    best.map(|(_, rewritten)| rewritten)
}

/// The token a connector handed out for one host. It carries no
/// `Debug`, so no `{:?}` anywhere in joy can print it by accident, and
/// no field of it is ever logged.
#[derive(Clone)]
pub struct HostToken {
    pub token: String,
    /// The forge kind the connector claims, which decides the user name
    /// the twin presents beside the token.
    pub kind: Option<ForgeKind>,
    /// Which login the token belongs to, for the surface. Never
    /// a secret.
    pub login: Option<String>,
    /// `keychain`, `file`, `gh`, `glab`, `tea` or `env`.
    pub source: Option<String>,
}

/// Everything a connector answered about one remote, cached per remote.
#[derive(Clone, Default)]
pub struct HostFacts {
    pub claimed: Option<ForgeKind>,
    /// Whether a connector claimed the host at all. A claimed host may
    /// have a twin even when it is in no table.
    pub claimed_by_plugin: bool,
    /// The connector's own `web-url` answer, which beats the table.
    pub web_url: Option<String>,
    pub token: Option<HostToken>,
}

impl HostFacts {
    /// The facts of a machine with no connector at all, for the callers
    /// and tests that supply their own.
    pub fn none() -> HostFacts {
        HostFacts::default()
    }
}

struct CachedFacts {
    facts: HostFacts,
    until: Instant,
}

static FACTS: Mutex<Option<BTreeMap<String, CachedFacts>>> = Mutex::new(None);

/// The longest a connector answer is reused when it named no expiry
/// (`min(expires_at - 60 s, 5 minutes)`).
const FACTS_TTL: Duration = Duration::from_secs(5 * 60);

/// How long the ABSENCE of a token is reused. It is short so that a sign in
/// made in another process is seen within seconds. The window only keeps one
/// operation's two legs and the next poll tick from each spawning a connector.
const NO_TOKEN_TTL: Duration = Duration::from_secs(5);

/// The grace the rule takes off a stated expiry.
const EXPIRY_GRACE: Duration = Duration::from_secs(60);

/// Forget everything a connector said about this host: a 401 does this
/// immediately and triggers one re-ask.
pub fn invalidate_facts(host: &str) {
    let host = host.to_ascii_lowercase();
    FACTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(BTreeMap::new)
        .retain(|key, _| !key.starts_with(&format!("{host}\u{1}")));
}

/// The grace the rule takes off a stated expiry; see [`token_ttl`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgWall {
    /// `owner/repo`, lowercased and without the `.git` tail.
    pub repo: String,
    /// The organisation's own settings page, where a person can approve Joy.
    pub url: Option<String>,
}

static WALLS: Mutex<Option<BTreeMap<String, OrgWall>>> = Mutex::new(None);

/// `owner/repo` of a remote, lowercased and without the `.git` tail, so
/// the ssh remote and its https twin give the same key.
fn repo_key(url: &str) -> String {
    let path = super::remote_url::RemoteUrl::parse(url)
        .map(|parsed| parsed.path)
        .unwrap_or_default();
    let path = path.trim_matches('/');
    // ONE `.git` tail, not every one: `trim_end_matches` strips repeatedly, so
    // a repository called `thing.git` would be keyed as `thing` and collide
    // with its neighbour.
    path.strip_suffix(".git")
        .unwrap_or(path)
        .to_ascii_lowercase()
}

/// The key one wall is remembered under: the host and the repository,
/// the same shape the connector answer was about.
fn wall_key(host: &str, repo: &str) -> String {
    format!("{}\u{1}{repo}", host.to_ascii_lowercase())
}

pub fn note_org_wall(host: &str, remote: &str, url: Option<String>) {
    if host.is_empty() {
        return;
    }
    let repo = repo_key(remote);
    WALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(BTreeMap::new)
        .insert(wall_key(host, &repo), OrgWall { repo, url });
}

pub fn org_wall(host: &str, remote: &str) -> Option<OrgWall> {
    let repo = repo_key(remote);
    WALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(BTreeMap::new)
        .get(&wall_key(host, &repo))
        .cloned()
}

/// Take back the wall around ONE remote: the connector answered
/// something else about it, so whatever was remembered is over.
fn note_no_org_wall(host: &str, remote: &str) {
    let repo = repo_key(remote);
    WALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(BTreeMap::new)
        .remove(&wall_key(host, &repo));
}

/// Forget every wall of this host: the connector is asked again and may
/// answer differently once an owner has approved Joy.
pub fn forget_org_wall(host: &str) {
    let prefix = format!("{}\u{1}", host.to_ascii_lowercase());
    WALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(BTreeMap::new)
        .retain(|key, _| !key.starts_with(&prefix));
}

/// Drop every cached connector answer (tests and logout).
pub fn invalidate_all_facts() {
    FACTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(BTreeMap::new)
        .clear();
    WALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(BTreeMap::new)
        .clear();
}

/// The key one connector answer is remembered under. The ACCESS is part of it:
/// on a host with several logins the direction tells a read only login from one
/// that may push, and otherwise a fetch would lend its read scoped token to the
/// push behind it.
fn facts_key(host: &str, remote: &str, access: crate::forge_plugins::Access) -> String {
    format!(
        "{}\u{1}{remote}\u{1}{}",
        host.to_ascii_lowercase(),
        access.as_str()
    )
}

fn cached_facts(key: &str) -> Option<HostFacts> {
    let now = Instant::now();
    let mut guard = FACTS.lock().unwrap_or_else(|e| e.into_inner());
    let cache = guard.get_or_insert_with(BTreeMap::new);
    let entry = cache.get(key)?;
    if entry.until <= now {
        cache.remove(key);
        return None;
    }
    Some(entry.facts.clone())
}

fn cache_facts(key: &str, facts: &HostFacts, ttl: Duration) {
    FACTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(BTreeMap::new)
        .insert(
            key.to_string(),
            CachedFacts {
                facts: facts.clone(),
                until: Instant::now() + ttl,
            },
        );
}

/// How long a token answer may be reused: `min(expires_at - 60 s, 5
/// minutes)`, and never a negative span.
fn token_ttl(expires_at: Option<&str>) -> Duration {
    let Some(expiry) = expires_at.and_then(parse_expiry) else {
        return FACTS_TTL;
    };
    let now = SystemTime::now();
    let left = expiry
        .duration_since(now)
        .unwrap_or(Duration::ZERO)
        .saturating_sub(EXPIRY_GRACE);
    left.min(FACTS_TTL)
}

fn parse_expiry(text: &str) -> Option<SystemTime> {
    let at = chrono::DateTime::parse_from_rfc3339(text.trim()).ok()?;
    let seconds = at.timestamp();
    if seconds < 0 {
        return None;
    }
    Some(UNIX_EPOCH + Duration::from_secs(seconds as u64))
}

/// The login this project pinned for this host: the per project app state file
/// joy-core computes, under `forgeLogin`. Never `project.yaml`, which is
/// committed and synced to the forge.
pub fn pinned_login(root: &Path, host: &str) -> Option<String> {
    let path = crate::auth::session::app_state_project_file(root).ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    let state: serde_json::Value = serde_json::from_str(&text).ok()?;
    state
        .get("forgeLogin")?
        .get(host)?
        .as_str()
        .map(str::to_string)
        .filter(|login| !login.is_empty())
}

/// Ask the connectors about this remote, at most once per host per TTL. Best
/// effort: a machine with no connector answers [`HostFacts::none`] and the
/// resolver falls back to the engine's table and the machine's own credentials.
pub fn host_facts(
    remote: &str,
    root: Option<&Path>,
    kind: HostKind,
    direction: ContactDirection,
) -> HostFacts {
    let host = super::contact::host_of(remote);
    let access = access_of(direction);
    let key = facts_key(&host, remote, access);
    if let Some(facts) = cached_facts(&key) {
        return facts;
    }
    match ask_connector(remote, &host, root, kind, access, false) {
        Asked::Answered(facts, ttl) => {
            cache_facts(&key, &facts, ttl.max(Duration::from_secs(1)));
            facts
        }
        // `busy` still after the one extra ask by [`ask_connector`], or the
        // connector could not be asked: nothing is learnt, so nothing is
        // cached. Caching an absence would send the next contact out with no
        // credential and read a stuck lock as "nobody is signed in".
        Asked::Busy | Asked::Unreachable => HostFacts::none(),
    }
}

/// What the one re-ask learned, for [`renew_token`]'s caller to act on.
pub enum Renewal {
    /// A usable token: the SAME leg is worth retrying with it.
    Token(HostToken),
    /// The renewal could not be attempted: transport failure, lock still busy
    /// after the one extra ask, or connector not askable. Never the person's
    /// turn to sign in; the forge could not be reached.
    Unreachable,
    /// A clean, definite answer that is not a token: the forge named a refusal,
    /// nobody is signed in any more, or the connector's own wall stands. The
    /// original failure stands unchanged.
    NotAvailable,
}

/// The one re-ask for the leg a 401 fell out of, for a token that worked
/// before. It never reads the cache (the 401 invalidated it) and asks with
/// `--renew`, which makes `fresh()` refresh whatever the local expiry says. A
/// usable answer is cached like a [`host_facts`] answer.
pub fn renew_token(
    remote: &str,
    root: Option<&Path>,
    kind: HostKind,
    direction: ContactDirection,
) -> Renewal {
    let host = super::contact::host_of(remote);
    let access = access_of(direction);
    match ask_connector(remote, &host, root, kind, access, true) {
        Asked::Answered(facts, ttl) => match facts.token.clone() {
            Some(token) => {
                cache_facts(
                    &facts_key(&host, remote, access),
                    &facts,
                    ttl.max(Duration::from_secs(1)),
                );
                Renewal::Token(token)
            }
            None => Renewal::NotAvailable,
        },
        Asked::Busy | Asked::Unreachable => Renewal::Unreachable,
    }
}

fn access_of(direction: ContactDirection) -> crate::forge_plugins::Access {
    match direction {
        ContactDirection::Push => crate::forge_plugins::Access::Write,
        ContactDirection::Fetch => crate::forge_plugins::Access::Read,
    }
}

enum Asked {
    /// A usable answer, cacheable exactly as it stands.
    Answered(HostFacts, Duration),
    /// `busy` still after the one extra ask this function gives it. Never
    /// cached as an absence.
    Busy,
    /// `renew` asked for a real attempt that could not be made: the connector
    /// could not be spawned or answered, or its `token` verb said `reason:
    /// "offline"`. Only under `renew`; an ordinary [`host_facts`] call caches a
    /// plugin error as an absence.
    Unreachable,
}

/// One call into the connector, shared by [`host_facts`] and [`renew_token`];
/// `renew` chooses which `token` verb is asked. Best effort: a machine with no
/// connector answers [`HostFacts::none`].
fn ask_connector(
    remote: &str,
    host: &str,
    root: Option<&Path>,
    kind: HostKind,
    access: crate::forge_plugins::Access,
    renew: bool,
) -> Asked {
    let mut context = match root {
        Some(root) => crate::forge_plugins::CallContext::in_project(root),
        None => crate::forge_plugins::CallContext::rootless(),
    }
    .with_host_kind(kind);
    if let Some(login) = root.and_then(|root| pinned_login(root, host)) {
        context = context.with_facts(crate::forge_plugins::CallerFacts {
            login: Some(login),
            ..Default::default()
        });
    }
    let target = crate::forge_plugins::Target::remote(remote);
    let Some(spec) = crate::forge_plugins::FORGE_PLUGINS
        .iter()
        .find(|spec| crate::forge_plugins::claims(spec, &target, &context))
    else {
        // Nothing claimed it. Remembered as well, so a poll on a
        // machine with no connector spawns nothing per contact.
        return Asked::Answered(HostFacts::none(), FACTS_TTL);
    };
    let ask = || {
        if renew {
            crate::forge_plugins::token_for_renew(spec, &target, access, &context)
        } else {
            crate::forge_plugins::token_for(spec, &target, access, &context)
        }
    };
    let mut answer = ask();
    if matches!(&answer, Ok(a) if a.reason.as_deref() == Some("busy")) {
        // `busy`: the connector waited its lock bound for the OTHER holder and
        // gave up. Asking once more gives that holder another bound, and the
        // connector returns the moment the lock frees; a blind sleep would cost
        // the whole bound.
        answer = ask();
        if matches!(&answer, Ok(a) if a.reason.as_deref() == Some("busy")) {
            return Asked::Busy;
        }
    }
    // Only under `renew`: the connector could not be reached, or its `token`
    // verb answered `offline`. Neither is the forge's refusal, so neither may
    // read as `needs_sign_in`. A non renewing call falls through to the
    // ANSWERED path with `token: None`.
    if renew {
        if let Err(ref e) = answer {
            tracing::debug!(forge = %host, error = %e, "the forge connector could not be asked for a renewal");
            return Asked::Unreachable;
        }
        if matches!(&answer, Ok(a) if !a.known && a.reason.as_deref() == Some("offline")) {
            return Asked::Unreachable;
        }
    }
    let mut ttl = FACTS_TTL;
    let mut walled = false;
    let token = match answer {
        Ok(answer) if answer.known => {
            ttl = token_ttl(answer.expires_at.as_deref());
            // The connector validated this token where it says so: a token from
            // its own vault was checked with `identity` before it went in, a
            // login chosen by the probe was chosen by asking the forge. The 403
            // and 404 rows need this on the first contact of a process.
            if validated_by_connector(answer.source.as_deref(), answer.chose_by.as_deref()) {
                note_token_worked(host, TokenProof::Connector);
            }
            // A token for this remote is the opposite of a wall around it,
            // whatever was remembered before.
            note_no_org_wall(host, remote);
            answer
                .token
                .filter(|t| !t.is_empty())
                .map(|token| HostToken {
                    token,
                    kind: token_kind(spec.id, answer.username.as_deref()),
                    login: answer.login.clone(),
                    source: answer.source.clone(),
                })
        }
        Ok(answer) => {
            // "Not this login" and "this organisation has not approved Joy"
            // differ and only the connector can tell. The wall travels to the
            // classifier, which would read the forge's 404 as "no such
            // repository".
            if answer.reason.as_deref() == Some("needs_org_approval") {
                note_org_wall(host, remote, answer.action.clone());
                note_token_worked(host, TokenProof::Connector);
                // A wall ends when an organisation owner acts, so it keeps the
                // full TTL instead of the five second window below; re-asking
                // every five seconds would spend the connector's REST budget.
                walled = true;
            } else {
                note_no_org_wall(host, remote);
            }
            None
        }
        // Reached only when `!renew`: the `renew` branch above already
        // answered `Unreachable` for this case.
        Err(e) => {
            tracing::debug!(forge = %host, error = %e, "the forge connector answered no token");
            None
        }
    };
    // An absent token is remembered for the short window above and re-asked, so
    // a sign in from another process is seen within seconds.
    if token.is_none() && !walled {
        ttl = NO_TOKEN_TTL;
    }
    let facts = HostFacts {
        claimed: ForgeKind::from_plugin_id(spec.id),
        claimed_by_plugin: true,
        web_url: crate::forge_plugins::web_url(spec, &target, &context),
        token,
    };
    Asked::Answered(facts, ttl)
}

/// Whether a `token` answer implies a token the CONNECTOR validated: `keychain`
/// and `file` are joy's vault (`identity` accepted it first), `probe` asks the
/// forge for `owner/repo` with the token. `gh`, `glab`, `tea` and environment
/// credentials were never validated and must not decide what a 404 means.
fn validated_by_connector(source: Option<&str>, chose_by: Option<&str>) -> bool {
    matches!(source, Some("keychain") | Some("file")) || chose_by == Some("probe")
}

/// The forge kind whose shape the twin presents. The connector's `username`
/// wins where it names one of the two allowed shapes; otherwise the connector
/// id decides. A token as user name with an empty password is never an answer.
///
/// A name never decides alone: `x-access-token` is GitHub and GitHub Enterprise
/// Server, `oauth2` is GitLab, Gitea, Forgejo and Codeberg. Where the connector
/// id already names a family of that shape, the id keeps it.
fn token_kind(plugin_id: &str, username: Option<&str>) -> Option<ForgeKind> {
    let claimed = ForgeKind::from_plugin_id(plugin_id);
    let of_shape = |shape: &str| claimed.filter(|kind| kind.token_user() == shape);
    match username.map(str::trim) {
        Some("x-access-token") => of_shape("x-access-token").or(Some(ForgeKind::GitHub)),
        Some("oauth2") => of_shape("oauth2").or(Some(ForgeKind::GitLab)),
        _ => claimed,
    }
}

/// Which of the two addresses a leg dials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Configured,
    /// The https twin, never written into `.git/config`.
    Twin,
}

#[derive(Clone)]
pub enum LegCredential {
    /// The machine's own chain: the ssh candidates, or the
    /// credential helper.
    Machine,
    /// A forge token from a connector, with the helper chain behind it
    /// inside the same contact.
    Token(HostToken),
}

impl LegCredential {
    /// The word the transport memory and the evidence carry.
    pub fn word(&self) -> &'static str {
        match self {
            LegCredential::Machine => "machine",
            LegCredential::Token(_) => "token",
        }
    }

    pub fn is_token(&self) -> bool {
        matches!(self, LegCredential::Token(_))
    }
}

/// Never the token, whatever the format string says.
impl std::fmt::Debug for LegCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LegCredential::Machine => f.write_str("Machine"),
            LegCredential::Token(token) => f
                .debug_struct("Token")
                .field("kind", &token.kind)
                .field("login", &token.login)
                .field("source", &token.source)
                .finish(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Leg {
    pub way: Way,
    pub url: String,
    pub transport: Transport,
    pub credential: LegCredential,
}

/// The candidate order for one operation, with the sentences that say why it
/// looks the way it does.
///
/// At most two legs per operation: a third attempt happens only after a person
/// acted.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The host the memory and ownership join key on: the CONFIGURED remote's
    /// host, whatever the twin dials. The throttle is keyed per host actually
    /// dialled (requests per second per host per machine), so each leg is
    /// charged to the host it dials.
    pub host: String,
    pub legs: Vec<Leg>,
    pub notes: Vec<String>,
    /// What the machine held for this host when the plan was made. The
    /// memory row a contact writes records these, so the row can be
    /// dropped as soon as one of them changes.
    pub probe: SshProbe,
}

impl Plan {
    /// The one leg of a caller that has its own credential (the platform's
    /// token).
    pub fn single(url: &str, credential: LegCredential) -> Plan {
        Plan {
            host: super::contact::host_of(url),
            legs: vec![Leg {
                way: Way::Configured,
                url: url.to_string(),
                transport: super::contact::transport_of(url),
                credential,
            }],
            notes: Vec::new(),
            probe: SshProbe::empty(),
        }
    }

    pub fn uses_twin(&self) -> bool {
        self.legs.iter().any(|leg| leg.way == Way::Twin)
    }

    pub fn why(&self) -> String {
        self.notes.join("; ")
    }
}

/// The candidate order for one operation, from facts already gathered. Pure:
/// machine facts, connector answers and git config are arguments. `kind`
/// decides one thing: whether the twin may be dialled with no credential at
/// all.
pub fn plan_with(
    configured: &str,
    facts: &HostFacts,
    memory: Option<&HostMemory>,
    probe: &SshProbe,
    kind: HostKind,
    insteadof: &dyn Fn(&str) -> Option<String>,
) -> Plan {
    let host = super::contact::host_of(configured);
    let transport = super::contact::transport_of(configured);
    let machine = Leg {
        way: Way::Configured,
        url: configured.to_string(),
        transport,
        credential: LegCredential::Machine,
    };
    let mut notes = Vec::new();
    if transport != Transport::Ssh {
        // The forge token first, then a credential from joy's own helper
        // runner, all inside ONE contact. The token rides the configured
        // remote; there is no twin to build.
        let credential = match (&facts.token, transport) {
            (Some(token), Transport::Https) => LegCredential::Token(token.clone()),
            _ => LegCredential::Machine,
        };
        return Plan {
            host,
            legs: vec![Leg {
                credential,
                ..machine
            }],
            notes,
            probe: probe.clone(),
        };
    }

    // An ssh remote. The twin is a consequence of "no working local ssh
    // credential", never of "a token exists".
    let twin = twin_leg(configured, &host, facts, kind, insteadof, &mut notes);
    let state = memory.map(|memory| memory.state);
    if state == Some(TransportState::SshWorked) {
        notes.push(format!(
            "ssh worked for {host} before, so joy stays on it whatever tokens exist"
        ));
        return Plan {
            host,
            legs: vec![machine],
            notes,
            probe: probe.clone(),
        };
    }
    let no_credential = !probe.usable();
    if no_credential {
        notes.extend(probe.notes.iter().cloned());
    }
    let wants_twin = no_credential || state.is_some_and(TransportState::wants_twin);
    let Some(twin) = twin else {
        return Plan {
            host,
            legs: vec![machine],
            notes,
            probe: probe.clone(),
        };
    };
    if wants_twin {
        if let Some(state) = state {
            notes.push(format!(
                "joy remembers {} for {host}, so it tries the https address first",
                state.as_str()
            ));
        }
        // Nothing to offer over ssh at all: the second contact would present
        // the same empty chain, so there is no second leg.
        let legs = if no_credential {
            vec![twin]
        } else {
            vec![twin, machine]
        };
        return Plan {
            host,
            legs,
            notes,
            probe: probe.clone(),
        };
    }
    Plan {
        host,
        legs: vec![machine, twin],
        notes,
        probe: probe.clone(),
    }
}

/// The twin leg, or `None` with the refusal written into `notes`.
fn twin_leg(
    configured: &str,
    host: &str,
    facts: &HostFacts,
    kind: HostKind,
    insteadof: &dyn Fn(&str) -> Option<String>,
    notes: &mut Vec<String>,
) -> Option<Leg> {
    // The address the person's ssh config really names: `git@work:o/r`
    // with `HostName github.com` has the twin of github.com, while the
    // configured ssh URL stays the ssh candidate.
    let dialled = super::ssh_config::effective_url(configured);
    let source = dialled.as_deref().unwrap_or(configured);
    let url = match facts.web_url.clone() {
        Some(url) => url,
        None => match twin_from_table(source) {
            Ok(url) => url,
            // A host the table does not know is refused by two different
            // sentences: nobody claims this host at all, or a connector claims
            // it and did not say where its web base is.
            Err(TwinRefusal::UnknownHost) if facts.claimed_by_plugin => {
                notes.push(TwinRefusal::NoWebBase.sentence(host));
                return None;
            }
            Err(refusal) => {
                notes.push(refusal.sentence(host));
                return None;
            }
        },
    };
    if let Some(rewritten) = insteadof(&url) {
        notes.push(TwinRefusal::InsteadOf { rewritten }.sentence(host));
        return None;
    }
    // "Nobody is signed in" is NOT a refusal. A one off operation a person
    // initiated (a clone, an explicit "check now") may contact an https remote
    // with no credential; a poll or worker tick may not. A public repository
    // with an ssh remote, no readable key and nobody signed in is reachable
    // over the twin only.
    let credential = match facts.token.clone() {
        Some(token) => LegCredential::Token(token),
        None if kind == HostKind::Interactive => {
            notes.push(format!(
                "nobody is signed in to {host}, so joy tries its https address with whatever this machine holds"
            ));
            LegCredential::Machine
        }
        None => {
            notes.push(format!(
                "nobody is signed in to {host}, so joy has no https credential to try"
            ));
            return None;
        }
    };
    Some(Leg {
        way: Way::Twin,
        url,
        transport: Transport::Https,
        credential,
    })
}

/// Whether this failure is the ssh authentication class failure that is
/// trigger (b): `class == Ssh` with `code == Auth`, read from
/// the error's own fields and never from its prose.
pub fn is_ssh_auth_failure(error: &git2::Error) -> bool {
    error.class() == git2::ErrorClass::Ssh && error.code() == git2::ErrorCode::Auth
}

thread_local! {
    /// Whether the contact on this thread failed with an ssh authentication
    /// class failure, read off the RAW libgit2 error because the classifier
    /// folds it together with an https 401, and only the former may send an
    /// operation to the twin.
    static SSH_AUTH_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The engine hands every failed contact's raw error here before it is
/// classified.
pub fn note_contact_error(transport: Transport, error: &git2::Error) {
    if transport == Transport::Ssh && is_ssh_auth_failure(error) {
        SSH_AUTH_FAILED.with(|failed| failed.set(true));
    }
}

/// Whether the contact that just ended was an ssh authentication
/// failure. Reading it clears it, so one contact's refusal is never read
/// as the next one's.
pub fn took_ssh_auth_failure() -> bool {
    SSH_AUTH_FAILED.with(|failed| failed.replace(false))
}

/// Run `work` against a state file of its own, one case at a time: every test
/// module that writes the file takes this lock.
#[cfg(test)]
pub(crate) fn with_state_file<T>(work: impl FnOnce(&Path) -> T) -> T {
    static SERIAL: Mutex<()> = Mutex::new(());
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Restore the previous path, so a finished case does not leave the next one
    // writing rows into the person's own state directory.
    let before = STATE_PATH.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(STATE_FILE);
    set_state_file(Some(path.clone()));
    let out = work(&path);
    set_state_file(before);
    out
}

#[cfg(test)]
mod tests;
