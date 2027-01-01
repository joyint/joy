// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The one headless git engine for forge sync, over git2, shared by the
//! platform, the desktop app and everything else that syncs a checkout with a
//! forge. The CLI verbs in [`super`] run here too (item rule, path scoped
//! commits, hook chaining), so a machine without a git binary works.
//!
//! FETCH_HEAD is never written or read here: git updates it without a lock, and
//! sharing it tore syncs apart. Fetches update the remote-tracking ref only,
//! and fast-forwards read that.

use std::path::{Path, PathBuf};

use crate::host::HostKind;

/// The forge family of a host for authentication: from the plugin that claims
/// the host (`claims`), else from the engine's table of github.com, gitlab.com
/// and codeberg.org.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeKind {
    GitHub,
    /// GitHub Enterprise Server: the same shape as github.com on a host name
    /// that says nothing about it, so the plugin's claim is needed.
    GitHubEnterprise,
    GitLab,
    /// Gitea, Forgejo and Codeberg: one implementation, one shape.
    Gitea,
}

impl ForgeKind {
    /// The kind a forge plugin's id names (`forge_plugins::FORGE_PLUGINS`).
    pub fn from_plugin_id(id: &str) -> Option<ForgeKind> {
        match id.trim().to_ascii_lowercase().as_str() {
            "github" => Some(ForgeKind::GitHub),
            "github-enterprise" | "ghes" => Some(ForgeKind::GitHubEnterprise),
            "gitlab" => Some(ForgeKind::GitLab),
            "gitea" | "forgejo" | "codeberg" => Some(ForgeKind::Gitea),
            _ => None,
        }
    }

    /// The user name this forge expects beside an access token (sent as the
    /// password): GitHub `x-access-token`, GitLab `oauth2`
    /// (doc/api/oauth2.md:409-417); the Gitea family accepts any name and gets
    /// `oauth2` (forgejo services/auth/method/util.go:60-67).
    pub fn token_user(self) -> &'static str {
        match self {
            ForgeKind::GitHub | ForgeKind::GitHubEnterprise => "x-access-token",
            ForgeKind::GitLab | ForgeKind::Gitea => "oauth2",
        }
    }
}

/// The engine's own table: github.com, gitlab.com, codeberg.org and their ssh
/// sub-domains (ssh.github.com, altssh.gitlab.com), nothing else. No guess by
/// name: a Gitea at `github.internal.example` would be taken for GitHub
/// Enterprise and a valid token would look refused. A self-hosted host is
/// identified by the plugin that claims it (`claims`).
pub fn known_forge_kind(host: &str) -> Option<ForgeKind> {
    let host = host.trim().to_ascii_lowercase();
    let host = host.split(':').next().unwrap_or(&host);
    let is = |name: &str| host == name || host.ends_with(&format!(".{name}"));
    if is("github.com") {
        return Some(ForgeKind::GitHub);
    }
    if is("gitlab.com") {
        return Some(ForgeKind::GitLab);
    }
    if is("codeberg.org") {
        return Some(ForgeKind::Gitea);
    }
    None
}

/// The user name to send beside an access token for this host. Never the shape
/// "token as user name with an EMPTY password": it fails on GitLab and counts
/// towards the failed-authentication ban. An unknown host gets `oauth2`, which
/// GitLab requires, the Gitea family accepts and GitHub ignores.
pub fn token_user(host: &str, claimed: Option<ForgeKind>) -> &'static str {
    claimed
        .or_else(|| known_forge_kind(host))
        .map(ForgeKind::token_user)
        .unwrap_or("oauth2")
}

/// Whether the libgit2 this build links can reach an https or ssh remote.
/// Without the `forge-net` feature every contact fails with "unsupported URL
/// protocol", a fault of the build and not of the network, credential or host.
pub fn transports_available() -> bool {
    let version = git2::Version::get();
    version.https() && version.ssh()
}

/// How this checkout talks to its forge: the platform with the account's OAuth
/// token, the desktop app with the machine's own credentials (ssh-agent,
/// credential helper). Forge kind and host kind are separate variants; the
/// plain ones take the quiet defaults.
#[derive(Clone)]
pub enum Auth {
    /// A forge access token (platform), for a host whose forge kind
    /// joy reads from the host name.
    Token(String),
    /// A forge access token for a host whose forge kind a plugin claimed, so
    /// the credential has the right shape on the first attempt.
    ClaimedToken(String, ForgeKind),
    /// The machine's own credentials (desktop), for a host that has not named
    /// its kind. Defaults to [`HostKind::Background`], so no prompt nobody will
    /// answer is shown.
    Local,
    /// The machine's own credentials for a host that named its kind; the prompt
    /// rule depends on it.
    LocalAs(HostKind),
}

/// How long a forge contact waits on a silent forge, set once per process: no
/// connection after ten seconds or nothing received for fifteen. Both are
/// socket bounds, not a cap on the whole transfer; a slow living transfer is
/// untouched.
const CONNECT_BOUND_MS: i32 = 10_000;
const SILENCE_BOUND_MS: i32 = 15_000;

/// joy's own silence bound on one contact, for the transport that reads neither
/// socket bound (WinHTTP; see [`over_plan`]). Wider than the socket bounds; an
/// arriving transfer or a person answering a prompt (`super::bound::hold`)
/// keeps the contact alive.
const CONTACT_BOUND: std::time::Duration = std::time::Duration::from_secs(20);

fn bound_forge_waits() {
    static BOUND: std::sync::Once = std::sync::Once::new();
    BOUND.call_once(|| {
        // SAFETY: libgit2 global options, set before any remote is opened
        // and never changed afterwards; the Once serialises the one call.
        unsafe {
            if let Err(e) = git2::opts::set_server_connect_timeout_in_milliseconds(CONNECT_BOUND_MS)
            {
                tracing::debug!(error = %e, "forge connect timeout not set");
            }
            if let Err(e) = git2::opts::set_server_timeout_in_milliseconds(SILENCE_BOUND_MS) {
                tracing::debug!(error = %e, "forge socket timeout not set");
            }
        }
    });
}

/// What a contact's libgit2 error means for the person. The error goes to the
/// classifier whole (code, class, status, message); the plain sentence comes
/// from the state, libgit2's own words only to the detail line, never a
/// surface.
fn contact_failed(
    url: &str,
    direction: super::contact::ContactDirection,
    e: git2::Error,
) -> anyhow::Error {
    let transport = super::contact::transport_of(url);
    // The resolver reads whether this was an ssh authentication failure off the
    // raw error before it is classified; it is the one refusal that sends a
    // contact to the twin.
    super::resolver::note_contact_error(transport, &e);
    // What joy actually put on the wire for this contact. A contact that ended
    // in `Cred::default()` ("I have nothing") presented no credential, although
    // `Auth::Local` claims one for every host.
    let credential = super::contact::presented_source()
        .unwrap_or(super::contact::CredentialSource::NonePresented);
    let mut evidence = super::contact::ContactEvidence::new(e, url, direction, credential);
    // The proxy this contact really went through: a 407 names the proxy and
    // never the forge. It travels in the cell `proxy::options_for` filled.
    if let Some(proxy) = super::proxy::current() {
        evidence = evidence.through_proxy(proxy);
    }
    // A 401 invalidates the cache immediately and triggers one re-ask. The
    // re-ask is the next operation's own plan; nothing here loops.
    if super::contact::wants_token_refresh(&evidence) {
        super::resolver::invalidate_facts(&evidence.host);
    }
    super::contact::failed(&evidence)
}

/// The proxy options of one contact; a proxy joy cannot speak to is returned as
/// the failure. No socket is opened for a refused proxy.
fn proxy_for(url: &str, repo: Option<&git2::Repository>) -> anyhow::Result<super::proxy::Proxy> {
    super::proxy::options_for(url, repo).map_err(|refused| anyhow::anyhow!("{refused}"))
}

fn remote_url_of(remote: &git2::Remote<'_>) -> String {
    remote.url().unwrap_or_default().to_string()
}

/// Notes a credential the callback really handed to libgit2 and returns it
/// unchanged. `Cred::default()` ("I have nothing to offer") notes nothing, so
/// an anonymous contact is never remembered as a credential that worked; that
/// tells a 404 "no such repository" from one "your organisation has not
/// approved Joy".
fn presented(
    source: super::contact::CredentialSource,
    word: &'static str,
    cred: Result<git2::Cred, git2::Error>,
) -> Result<git2::Cred, git2::Error> {
    if cred.is_ok() {
        super::contact::note_credential(source);
        USED_CREDENTIAL.with(|used| used.set(Some(word)));
    }
    cred
}

thread_local! {
    /// The credential source of this contact in the four words the transport
    /// memory keeps (`agent`, `key`, `helper`, `token`).
    /// [`super::contact::CredentialSource`] has no word for a key file, which
    /// must not be called an agent.
    static USED_CREDENTIAL: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

/// The word of the last credential of this contact, read and cleared.
fn take_used_credential() -> Option<&'static str> {
    USED_CREDENTIAL.with(|used| used.take())
}

impl Auth {
    /// A token for a host joy identifies by its name.
    pub fn token(token: impl Into<String>) -> Self {
        Auth::Token(token.into())
    }

    /// Whether a credential rides with a contact under this auth, which decides
    /// its request weight: a credentialed request to a private repository is
    /// answered 401 once and replayed, so it costs one request more than an
    /// anonymous one.
    fn credentialed(&self) -> bool {
        match self {
            Auth::Token(token) | Auth::ClaimedToken(token, _) => !token.is_empty(),
            Auth::Local | Auth::LocalAs(_) => true,
        }
    }

    /// The queue this credential's contacts stand in: a fingerprint of the
    /// token, never the token, and nothing for the machine's own credentials,
    /// which are one identity per machine and keep the host's queue.
    pub fn lane(&self) -> Option<String> {
        match self {
            Auth::Token(token) | Auth::ClaimedToken(token, _) if !token.is_empty() => {
                use sha2::Digest;
                let digest = sha2::Sha256::digest(token.as_bytes());
                Some(digest.iter().take(8).map(|b| format!("{b:02x}")).collect())
            }
            _ => None,
        }
    }

    /// A token for a host a plugin claimed, whose shape is right on the first
    /// attempt.
    pub fn token_for(token: impl Into<String>, forge: ForgeKind) -> Self {
        Auth::ClaimedToken(token.into(), forge)
    }

    pub fn local(kind: HostKind) -> Self {
        Auth::LocalAs(kind)
    }

    /// A token host is the platform or a worker and is never prompted.
    pub fn host_kind(&self) -> HostKind {
        match self {
            Auth::Token(_) | Auth::ClaimedToken(..) => HostKind::Background,
            Auth::Local => HostKind::default(),
            Auth::LocalAs(kind) => *kind,
        }
    }

    /// Whether this caller resolves: `Auth::Local` is the machine's own
    /// credentials, which the resolver is about. A caller that already holds a
    /// token (the platform) makes one contact over the remote it was given.
    fn is_local(&self) -> bool {
        matches!(self, Auth::Local | Auth::LocalAs(_))
    }

    fn claimed_kind(&self) -> Option<ForgeKind> {
        match self {
            Auth::ClaimedToken(_, forge) => Some(*forge),
            _ => None,
        }
    }

    /// The credentials callback for this host, as the closure, so tests can
    /// drive it: git2 0.21 keeps the installed callback in a private field
    /// (remote_callbacks.rs:20-29). Runs the resolver under this `Auth`'s own
    /// host kind; contacts go through [`Auth::callbacks_as`].
    #[cfg(test)]
    fn credential_source(
        &self,
        source: CredSource,
    ) -> impl FnMut(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error> + 'static
    {
        self.credential_source_as(self.host_kind(), source)
    }

    /// [`Auth::credential_source`] for a host kind that is not this `Auth`'s
    /// own: a leg may carry a token (which reads as `Background`) while the
    /// prompt rule depends on the caller's kind.
    fn credential_source_as(
        &self,
        kind: HostKind,
        source: CredSource,
    ) -> impl FnMut(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error> + 'static
    {
        let token = match self {
            Auth::Token(token) | Auth::ClaimedToken(token, _) => {
                Some(token.clone()).filter(|t| !t.is_empty())
            }
            Auth::Local | Auth::LocalAs(_) => None,
        };
        let claimed = self.claimed_kind();
        // The same resolver for both: for a token host it serves the
        // two cases a token cannot, a remote an insteadOf rule rewrote
        // to ssh and a token the forge refused.
        let mut chain = LocalChain::new(kind);
        let mut attempts = 0u32;
        let mut token_refused = false;
        move |url: &str, username: Option<&str>, allowed: git2::CredentialType| {
            // The forge asked joy something, so it is talking to us
            // (`super::bound`): a credential dance can take longer than the
            // silence bound when a helper opens a window.
            super::bound::heartbeat();
            // Honour the `allowed` mask: otherwise an insteadOf rewrite to ssh
            // answers "authentication callback returned unsupported credentials
            // type" (ssh_libssh2.c:415-418) and the person is told the token is
            // wrong.
            let Some(token) = token
                .as_deref()
                .filter(|_| allowed.contains(git2::CredentialType::USER_PASS_PLAINTEXT))
            else {
                return chain.credential(url, username, allowed, &source);
            };
            attempts += 1;
            let host = host_of_url(url);
            let token_presented = super::contact::CredentialSource::TokenPresented;
            match attempts {
                1 => presented(
                    token_presented,
                    "token",
                    git2::Cred::userpass_plaintext(token_user(&host, claimed), token),
                ),
                // Only for a host nobody claimed and no table knows: a
                // self-hosted forge joy has not met. Never the
                // empty-password shape.
                2 if claimed.is_none() && known_forge_kind(&host).is_none() => presented(
                    token_presented,
                    "token",
                    git2::Cred::userpass_plaintext(other_token_user(&host), token),
                ),
                _ => {
                    if !token_refused {
                        token_refused = true;
                        // Names the refused token in the chain's final
                        // sentence.
                        chain.note(format!(
                            "{host} refused the access token (sent as {})",
                            token_user(&host, claimed)
                        ));
                    }
                    chain.credential(url, username, allowed, &source)
                }
            }
        }
    }

    /// The callbacks of one contact; both slots are filled only here: the
    /// credential resolver and the one `certificate_check` closure (git2 0.21
    /// holds one per contact, remote_callbacks.rs:27), which decides the ssh
    /// host key and leaves the TLS chain to libgit2.
    fn callbacks(&self, source: CredSource) -> git2::RemoteCallbacks<'static> {
        self.callbacks_as(self.host_kind(), source)
    }

    /// [`Auth::callbacks`] for a stated host kind; see
    /// [`Auth::credential_source_as`].
    fn callbacks_as(&self, kind: HostKind, source: CredSource) -> git2::RemoteCallbacks<'static> {
        bound_forge_waits();
        let mut callbacks = git2::RemoteCallbacks::new();
        // Built before the resolver takes `source`: both read the remote URL as
        // the person configured it, which carries the port and the `Host`
        // alias.
        let trust = super::certificates::check(kind, source.configured.clone());
        callbacks.credentials(self.credential_source_as(kind, source));
        callbacks.certificate_check(trust);
        beating(&mut callbacks);
        callbacks
    }
}

/// Wires every libgit2 callback that says "the forge is still talking" to the
/// heartbeat of [`super::bound`], making joy's bound a silence bound: while
/// bytes arrive it never runs out. Only slots joy does not fill itself;
/// `credentials`, `certificate_check` and a replaced `transfer_progress` (the
/// clone) beat in their own closures.
fn beating(callbacks: &mut git2::RemoteCallbacks<'static>) {
    callbacks.transfer_progress(|_| {
        super::bound::heartbeat();
        true
    });
    callbacks.sideband_progress(|_| {
        super::bound::heartbeat();
        true
    });
    callbacks.pack_progress(|_, _, _| super::bound::heartbeat());
    callbacks.push_transfer_progress(|_, _, _| super::bound::heartbeat());
    callbacks.update_tips(|_, _, _| {
        super::bound::heartbeat();
        true
    });
}

/// The other of the two token user names, for a host joy knows nothing about;
/// never the empty-password shape.
fn other_token_user(host: &str) -> &'static str {
    match token_user(host, None) {
        "oauth2" => "x-access-token",
        _ => "oauth2",
    }
}

fn host_of_url(url: &str) -> String {
    super::remote_url::RemoteUrl::parse(url)
        .map(|parsed| parsed.host)
        .unwrap_or_default()
}

/// One candidate the resolver offers libgit2, in order.
enum Step {
    Agent,
    Key {
        path: PathBuf,
        public: Option<PathBuf>,
        passphrase: Option<String>,
    },
    Helper,
}

/// What was handed over last. libgit2 re-enters the credentials callback while
/// the answer is `GIT_EAUTH` (ssh_libssh2.c:855-880), so a second call is the
/// refusal of the first answer.
enum Presented {
    Agent,
    Key(PathBuf),
    Helper,
}

/// The resolver for one contact: built on the first callback from the URL
/// libgit2 really contacts (after insteadOf and redirect), then walked one
/// candidate per re-entry. The chain's length is the only cap.
struct LocalChain {
    kind: HostKind,
    /// Notes from before the chain was built (the token the forge refused), so
    /// that the final sentence names everything that was tried.
    prelude: Vec<String>,
    state: Option<ChainState>,
}

struct ChainState {
    kind: HostKind,
    host: String,
    /// The user name, decided once: libgit2 keeps the first one for the whole
    /// contact (ssh_libssh2.c:865).
    user: String,
    steps: std::collections::VecDeque<Step>,
    /// Why each missing candidate is missing, in the person's words.
    notes: Vec<String>,
    presented: Option<Presented>,
    usernames: u32,
    defaulted: bool,
    /// The remote is an ssh one, which decides the error class an
    /// exhausted chain carries (see [`LocalChain::credential`]).
    ssh: bool,
    /// The agent step was offered blind: joy's own probe found no agent and the
    /// Windows carve out offered one anyway. A refusal then says no agent
    /// answered, because none was known to be there.
    blind_agent: bool,
    /// `SSH_AUTH_SOCK` pointed at this host's `IdentityAgent` for as long as
    /// this contact lasts. Dropped with the chain, so the socket of a `Host
    /// work` does not follow later github.com contacts of the same process.
    _agent: super::ssh_config::AgentScope,
}

impl LocalChain {
    fn new(kind: HostKind) -> LocalChain {
        LocalChain {
            kind,
            prelude: Vec::new(),
            state: None,
        }
    }

    fn note(&mut self, note: String) {
        match &mut self.state {
            Some(state) => state.notes.push(note),
            None => self.prelude.push(note),
        }
    }

    fn credential(
        &mut self,
        url: &str,
        username_from_url: Option<&str>,
        allowed: git2::CredentialType,
        source: &CredSource,
    ) -> Result<git2::Cred, git2::Error> {
        if self.state.is_none() {
            let mut state = ChainState::prepare(
                url,
                username_from_url,
                self.kind,
                source.configured.as_deref(),
            );
            let mut notes = std::mem::take(&mut self.prelude);
            notes.append(&mut state.notes);
            state.notes = notes;
            self.state = Some(state);
        }
        let state = self.state.as_mut().expect("the chain was just prepared");
        if allowed.contains(git2::CredentialType::USERNAME) {
            return state.user_name();
        }
        state.note_refusal(url);
        loop {
            let Some(step) = state.take_next(allowed) else {
                if !state.defaulted && allowed.contains(git2::CredentialType::DEFAULT) {
                    state.defaulted = true;
                    // nothing to offer: not a credential, so it is not noted as
                    // one ([`presented`])
                    return git2::Cred::default();
                }
                // Typed: an exhausted chain means no credential for this host,
                // which is `needs_sign_in`, never "the forge answered with an
                // error". The class follows the transport: the ssh branch of
                // the classifier reads the class, the https branch the
                // transport.
                let class = if state.ssh {
                    git2::ErrorClass::Ssh
                } else {
                    git2::ErrorClass::Http
                };
                return Err(git2::Error::new(
                    git2::ErrorCode::Auth,
                    class,
                    state.exhausted(),
                ));
            };
            match step {
                Step::Agent => {
                    state.presented = Some(Presented::Agent);
                    return presented(
                        super::contact::CredentialSource::AgentPresented,
                        "agent",
                        git2::Cred::ssh_key_from_agent(&state.user),
                    );
                }
                Step::Key {
                    path,
                    public,
                    passphrase,
                } => {
                    state.presented = Some(Presented::Key(path.clone()));
                    return presented(
                        // The rule knows four sources and no fifth: a key file
                        // is the machine's own ssh credential, the same
                        // classifier branch as the agent.
                        super::contact::CredentialSource::AgentPresented,
                        "key",
                        git2::Cred::ssh_key(
                            &state.user,
                            public.as_deref(),
                            &path,
                            passphrase.as_deref(),
                        ),
                    );
                }
                Step::Helper => match source.config.as_ref() {
                    Some(config) => {
                        match super::credential_helper::get(
                            config,
                            url,
                            username_from_url,
                            state.kind,
                        ) {
                            Ok(Some(credential)) => {
                                state.presented = Some(Presented::Helper);
                                return presented(
                                    super::contact::CredentialSource::HelperPresented,
                                    "helper",
                                    git2::Cred::userpass_plaintext(
                                        &credential.username,
                                        &credential.password,
                                    ),
                                );
                            }
                            Ok(None) => state.notes.push(format!(
                                "no credential helper is configured for {}",
                                state.host
                            )),
                            Err(failure) => state.notes.push(failure.to_string()),
                        }
                    }
                    None => state.notes.push(
                        "there is no git configuration to read a credential helper from"
                            .to_string(),
                    ),
                },
            }
        }
    }
}

impl ChainState {
    fn prepare(
        url: &str,
        username_from_url: Option<&str>,
        kind: HostKind,
        configured: Option<&str>,
    ) -> ChainState {
        let parsed = super::remote_url::RemoteUrl::parse(url);
        let host = parsed
            .as_ref()
            .map(|p| p.host.clone())
            .unwrap_or_else(|| url.to_string());
        let url_user = username_from_url
            .map(str::to_string)
            .or_else(|| parsed.as_ref().and_then(|p| p.user.clone()));
        let mut notes = Vec::new();
        let mut steps = std::collections::VecDeque::new();
        let mut user = url_user.clone().unwrap_or_else(|| "git".to_string());
        let ssh = parsed.as_ref().map(|p| p.transport) == Some(super::remote_url::Transport::Ssh);
        let mut blind_agent = false;
        let mut agent_scope = super::ssh_config::AgentScope::none();
        match parsed.as_ref().map(|p| p.transport) {
            Some(super::remote_url::Transport::Ssh) => {
                let settings = super::ssh_config::for_contact(&host, configured);
                match settings.refusal() {
                    // Second line of defence behind `guard_transport`, for a
                    // URL that only appeared after an insteadOf rewrite.
                    Some(sentence) => notes.push(sentence),
                    None => {
                        // Before the agent is probed, because the probe
                        // reads the same variable libssh2 will read.
                        agent_scope = super::ssh_config::AgentScope::apply(&settings);
                        let agent = super::ssh_auth::probe_agent();
                        let chain = super::ssh_auth::chain_for(
                            &host,
                            url_user.as_deref(),
                            &settings,
                            kind,
                            &agent,
                            cfg!(windows),
                        );
                        user = chain.user;
                        blind_agent = chain.agent_blind;
                        notes.extend(chain.notes);
                        for candidate in chain.candidates {
                            steps.push_back(match candidate {
                                super::ssh_auth::SshCandidate::Agent => Step::Agent,
                                super::ssh_auth::SshCandidate::Key {
                                    path,
                                    public,
                                    passphrase,
                                } => Step::Key {
                                    path,
                                    public,
                                    passphrase,
                                },
                            });
                        }
                    }
                }
            }
            Some(transport) if transport.takes_helper() => steps.push_back(Step::Helper),
            _ => {}
        }
        ChainState {
            kind,
            host,
            user,
            steps,
            notes,
            presented: None,
            usernames: 0,
            defaulted: false,
            ssh,
            blind_agent,
            _agent: agent_scope,
        }
    }

    /// The one user name, however often libgit2 asks for it.
    fn user_name(&mut self) -> Result<git2::Cred, git2::Error> {
        self.usernames += 1;
        if self.usernames > 3 {
            return Err(git2::Error::from_str(&format!(
                "{} kept asking for a user name; joy answered {} every time",
                self.host, self.user
            )));
        }
        git2::Cred::username(&self.user)
    }

    /// A re-entry means the forge refused what was offered last.
    fn note_refusal(&mut self, url: &str) {
        match self.presented.take() {
            // "refused" only where joy knows there was something to refuse.
            // Where the agent was offered blind (the Windows carve out),
            // nothing is known about what it holds, and the sentence says
            // nobody answered.
            Some(Presented::Agent) if self.blind_agent => self
                .notes
                .push(format!("no ssh agent answered for {}", self.host)),
            Some(Presented::Agent) => self.notes.push(format!(
                "the ssh agent's identities were refused by {}",
                self.host
            )),
            Some(Presented::Key(path)) => self.notes.push(format!(
                "key {} was refused by {}",
                path.display(),
                self.host
            )),
            Some(Presented::Helper) => {
                self.notes.push(format!(
                    "the credential from your credential helper was refused by {}",
                    self.host
                ));
                // The half git2 never runs: the helper is told to
                // erase it, so the next contact does not replay a
                // revoked entry (cred.rs:395, :415).
                super::credential_helper::refused(url);
            }
            None => {}
        }
    }

    fn take_next(&mut self, allowed: git2::CredentialType) -> Option<Step> {
        while let Some(step) = self.steps.pop_front() {
            let fits = match &step {
                Step::Agent | Step::Key { .. } => allowed.contains(git2::CredentialType::SSH_KEY),
                Step::Helper => allowed.contains(git2::CredentialType::USER_PASS_PLAINTEXT),
            };
            if fits {
                return Some(step);
            }
            self.notes.push(format!(
                "{} does not accept the credential joy had for it",
                self.host
            ));
        }
        None
    }

    /// Everything joy tried and everything it could not try, in one sentence;
    /// the person reads this instead of libgit2's "error authenticating".
    fn exhausted(&self) -> String {
        let mut sentence = format!("no usable credential for {}", self.host);
        if !self.notes.is_empty() {
            sentence.push_str(": ");
            sentence.push_str(&self.notes.join("; "));
        }
        sentence
    }
}

/// Refuse a remote joy cannot speak to before libgit2 opens a socket: behind
/// `ProxyCommand` or `ProxyJump` it would be contacted directly and fail with a
/// DNS or connect error naming the wrong cause.
fn guard_transport(url: Option<&str>) -> anyhow::Result<()> {
    guard_transport_with(url, super::known_hosts::user_file_refusal)
}

/// [`guard_transport`] with the known_hosts verdict passed in: the production
/// verdict is read once per process from the real `~/.ssh/known_hosts` (a
/// `OnceLock`), which a test cannot arrange.
fn guard_transport_with(
    url: Option<&str>,
    known_hosts_refusal: impl FnOnce() -> Option<String>,
) -> anyhow::Result<()> {
    if let Some(sentence) = url.and_then(super::ssh_config::refusal_for_url) {
        anyhow::bail!("{sentence}");
    }
    // One line libssh2 cannot parse makes it discard the whole
    // `~/.ssh/known_hosts` and end the ssh connection with "error reading
    // known_hosts" (libgit2 reads it before joy's callback). Said here once per
    // process, with the line number; only ssh contacts read the file.
    if url.map(super::contact::transport_of) == Some(super::contact::Transport::Ssh) {
        if let Some(sentence) = known_hosts_refusal() {
            anyhow::bail!("{sentence}");
        }
    }
    Ok(())
}

/// [`guard_transport`] for a remote that is already open.
fn guard_remote(remote: &git2::Remote<'_>) -> anyhow::Result<()> {
    guard_transport(remote.url().ok())
}

/// The remote joy contacts: the configured one ([`origin_or_first`]), refused
/// when joy cannot speak to it, dialled at the address the person's ssh config
/// names. libgit2 reads no ssh config, so `git@work:o/r.git` with `Host work /
/// HostName git.example.com / Port 2222` would be looked up as `work` on port
/// 22. Where the config renames the host or moves the port, joy hands libgit2
/// an anonymous remote on the real address; `.git/config` is never touched, and
/// an unrenamed remote is returned as it is.
fn contact_remote(
    repo: &git2::Repository,
    direction: super::contact::ContactDirection,
) -> anyhow::Result<git2::Remote<'_>> {
    let remote = origin_or_first(repo)?;
    guard_remote(&remote)?;
    let Some(configured) = remote.url().ok().map(str::to_string) else {
        return Ok(remote);
    };
    // git honours `remote.<name>.pushurl` for a push, libgit2 only half: it
    // picks the transport from the push url, then the local transport pushes to
    // `remote->url` (transports/local.c:396-397), failing with "failed to
    // resolve path <the https url>" for an https url plus a path push url.
    // Dialling the push url itself fixes that.
    let push_url = (direction == super::contact::ContactDirection::Push)
        .then(|| remote.pushurl().ok().flatten().map(str::to_string))
        .flatten()
        .filter(|pushurl| *pushurl != configured);
    let url = push_url.clone().unwrap_or(configured);
    // joy's own `HostName` rewrite, unless an `insteadOf` rule owns the
    // address (libgit2 applies those itself).
    let dialled = (!rewritten_by_insteadof(repo, &url))
        .then(|| super::ssh_config::effective_url(&url))
        .flatten();
    match (push_url, dialled) {
        // Nothing to change: the configured remote, so its refspecs and its
        // tracking refs stand.
        (None, None) => Ok(remote),
        (push, dialled) => {
            let url = dialled.or(push).unwrap_or(url);
            drop(remote);
            repo.remote_anonymous(&url).map_err(err)
        }
    }
}

/// Whether an `insteadOf` rule rewrites this URL; then joy leaves the address
/// alone. libgit2 applies those rules to the URL as configured
/// (remote.c:254-255, :509-510), and git before ssh reads its config; joy's
/// `HostName` rewrite runs earlier and would hide the rule. Which rule wins is
/// the resolver's prediction.
fn rewritten_by_insteadof(repo: &git2::Repository, url: &str) -> bool {
    let Ok(config) = repo.config() else {
        return false;
    };
    let mut matched = false;
    for glob in ["url.*.insteadof", "url.*.pushinsteadof"] {
        let Ok(entries) = config.entries(Some(glob)) else {
            continue;
        };
        let _ = entries.for_each(|entry| {
            if let Ok(prefix) = entry.value() {
                if !prefix.is_empty() && url.starts_with(prefix) {
                    matched = true;
                }
            }
        });
    }
    matched
}

/// The item reference rule for a commit the engine writes where nobody can be
/// asked (platform job and item writes, seeding paths, agent fallback commit).
/// libgit2 runs no hooks, so `.joy/hooks/commit-msg` never sees these messages;
/// it warns and proceeds, because a refusal would strand a write that already
/// happened.
fn warn_about_a_missing_item(repo_dir: &Path, message: &str) {
    let Some(acronym) = crate::store::load_project(repo_dir)
        .ok()
        .and_then(|project| project.acronym)
    else {
        return;
    };
    crate::commit_msg::warn_unless_referenced(message, &acronym);
}

/// The external clean/smudge filter `.gitattributes` puts on `path`, if any.
/// libgit2 runs no filter program: with `filter=lfs` a libgit2 commit stores
/// the whole file instead of a pointer, so joy refuses such a path.
fn external_filter(repo: &git2::Repository, path: &Path) -> Option<String> {
    repo.get_attr(path, "filter", git2::AttrCheckFlags::default())
        .ok()
        .flatten()
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The refusal for the paths [`external_filter`] named: which paths, which
/// filter, and what to do with them instead.
fn refuse_filtered_paths(filtered: Vec<String>) -> anyhow::Result<()> {
    if filtered.is_empty() {
        return Ok(());
    }
    anyhow::bail!(
        "these paths are governed by an external content filter, and joy's git \
         engine runs none: {}\n  = note: committing them here would store the \
         file instead of the filter's pointer\n  \
         = help: commit them with git, or take them out of this working tree",
        filtered.join(", ")
    )
}

/// The paths a commit of `index` would write that an external content filter
/// governs, refused by name. Only paths the commit carries count (index against
/// the parent's tree): deletions and unstaged paths do not.
fn refuse_filtered_staged_paths(
    repo: &git2::Repository,
    index: &git2::Index,
    parent: Option<&git2::Commit>,
) -> anyhow::Result<()> {
    let tree = parent
        .map(|commit| commit.tree())
        .transpose()
        .map_err(err)?;
    let diff = repo
        .diff_tree_to_index(tree.as_ref(), Some(index), None)
        .map_err(err)?;
    let mut filtered = Vec::new();
    for delta in diff.deltas() {
        if delta.status() == git2::Delta::Deleted {
            continue;
        }
        let Some(path) = delta.new_file().path() else {
            continue;
        };
        if let Some(filter) = external_filter(repo, path) {
            filtered.push(format!("{} (filter={filter})", path.display()));
        }
    }
    refuse_filtered_paths(filtered)
}

/// The paths staged or changed outside `pathspecs`: what a scoped joy commit
/// did not take. Tracked paths only (index against HEAD, worktree against
/// index): untracked files would make the sentence true in nearly every
/// repository. An unreadable checkout answers nothing: a sentence must never be
/// said on doubt.
pub fn changes_outside(repo_dir: &Path, pathspecs: &[String]) -> Vec<String> {
    let Ok(repo) = open(repo_dir) else {
        return Vec::new();
    };
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(false).include_ignored(false);
    let Ok(statuses) = repo.statuses(Some(&mut opts)) else {
        return Vec::new();
    };
    let mut paths: Vec<String> = statuses
        .iter()
        .filter_map(|entry| entry.path().ok().map(str::to_string))
        .filter(|path| {
            !pathspecs
                .iter()
                .any(|spec| path == spec || path.starts_with(&format!("{spec}/")))
        })
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

fn origin_or_first<'r>(repo: &'r git2::Repository) -> anyhow::Result<git2::Remote<'r>> {
    match repo.find_remote("origin") {
        Ok(remote) => Ok(remote),
        Err(_) => {
            let remotes = repo.remotes().map_err(err)?;
            let name = remotes
                .get(0)
                .map_err(|_| anyhow::anyhow!("no remote configured"))?
                .ok_or_else(|| anyhow::anyhow!("remote name is not utf-8"))?
                .to_string();
            repo.find_remote(&name).map_err(err)
        }
    }
}

/// The process state libgit2 needs before joy reads anything: git's system
/// config rule and the one TLS trust decision. Every entry into libgit2 here
/// calls this first, also calls that only read git config, because the first
/// decides what git config is.
fn git_environment() {
    git_config_environment();
    // The process wide TLS trust decision, which must run before the first
    // contact and does so here, because every entry into libgit2 passes through
    // this function. It reads git config, so it runs after the search path
    // above is settled.
    crate::apply_ca_locations();
}

/// git's rule for its system config, which libgit2 does not know: with
/// `GIT_CONFIG_NOSYSTEM` true the system-wide gitconfig is not read
/// (git-config(1)); libgit2 always adds it. The search path is process state,
/// changed only when the variable changes, under one lock.
fn git_config_environment() {
    static APPLIED: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);
    let nosystem = std::env::var("GIT_CONFIG_NOSYSTEM").is_ok_and(|value| git_bool(&value));
    let mut applied = APPLIED.lock().unwrap_or_else(|e| e.into_inner());
    if *applied == Some(nosystem) {
        return;
    }
    // SAFETY: libgit2's search paths are global; every change goes through
    // this lock, and joy reads config only after passing through here.
    let result = unsafe {
        if nosystem {
            git2::opts::set_search_path(git2::ConfigLevel::System, "")
        } else {
            git2::opts::reset_search_path(git2::ConfigLevel::System)
        }
    };
    if result.is_ok() {
        *applied = Some(nosystem);
    }
}

/// A boolean the way git reads one from its environment: true, yes, on or
/// a non-zero number; anything else, the empty value included, is false.
fn git_bool(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    matches!(value.as_str(), "true" | "yes" | "on") || value.parse::<i64>().is_ok_and(|n| n != 0)
}

/// Open the repository that holds `dir` (`discover`, not `open`): project roots
/// may sit inside a larger repo, and for an exact root discover is the same
/// thing.
fn open(dir: &Path) -> Result<git2::Repository, git2::Error> {
    git_environment();
    git2::Repository::discover(dir)
}

/// Everything the credential resolver needs about one contact beside
/// the URL libgit2 hands it.
pub(crate) struct CredSource {
    /// The credential-helper config for a repo: repo-level settings
    /// (insteadOf, per-repo helpers) included; the global config as
    /// the fallback when there is no repo yet (clone).
    config: Option<git2::Config>,
    /// The remote URL as the person configured it. libgit2 hands the callback
    /// the URL it dials, which after the `HostName` rewrite
    /// ([`contact_remote`]) names the real host; the `Host` block with its
    /// `IdentityFile`, `IdentityAgent` and `User` would be invisible to the
    /// chain.
    configured: Option<String>,
}

/// The source for a contact on a repository: its config, and the URL of the
/// remote the contact runs over ([`origin_or_first`]).
fn cred_source(repo: Option<&git2::Repository>) -> CredSource {
    git_environment();
    match repo {
        Some(r) => CredSource {
            config: r.config().and_then(|mut c| c.snapshot()).ok(),
            configured: origin_or_first(r)
                .ok()
                .and_then(|remote| remote.url().ok().map(str::to_string)),
        },
        None => CredSource {
            config: git2::Config::open_default().ok(),
            configured: None,
        },
    }
}

impl CredSource {
    /// Nothing to read: no config and no configured remote. What the shape
    /// tests hand the resolver.
    #[cfg(test)]
    fn none() -> CredSource {
        CredSource {
            config: None,
            configured: None,
        }
    }
}

use super::resolver::{Leg, LegCredential, Plan, Way};

/// The candidate order for one operation on this checkout. A caller that
/// already holds a credential (the platform's token) gets one contact over the
/// configured remote. Only `Auth::Local` resolves.
fn contact_plan(
    repo: &git2::Repository,
    auth: &Auth,
    direction: super::contact::ContactDirection,
) -> anyhow::Result<Plan> {
    let url = {
        let remote = origin_or_first(repo)?;
        guard_remote(&remote)?;
        remote_url_of(&remote)
    };
    // A caller with its own credential, and a remote with no forge behind it (a
    // path, `file://`, the git protocol), get one contact over the configured
    // remote: asking a connector about a directory would spawn three processes
    // per contact and learn nothing.
    let transport = super::contact::transport_of(&url);
    if !auth.is_local() || transport == super::contact::Transport::Local {
        return Ok(Plan::single(&url, LegCredential::Machine));
    }
    let host = super::contact::host_of(&url);
    let over_ssh = transport == super::contact::Transport::Ssh;
    // Trigger (a), established before the contact: has this machine any ssh
    // credential for the host at all?
    let probe = if over_ssh {
        super::resolver::probe_ssh(&host, Some(&url), auth.host_kind())
    } else {
        super::resolver::SshProbe::empty()
    };
    let memory = fresh_memory(&host, &probe, over_ssh);
    // A host ssh already worked for never goes to the twin, whatever tokens
    // exist, so no connector is asked for one.
    let ssh_works = memory
        .as_ref()
        .is_some_and(|memory| memory.state == super::resolver::TransportState::SshWorked);
    // The connector is asked per host and not per contact; the answer of the
    // last five minutes is what a 1 Hz poll reads.
    let root = repo.workdir().map(Path::to_path_buf);
    let facts = if ssh_works {
        super::resolver::HostFacts::none()
    } else {
        super::resolver::host_facts(&url, root.as_deref(), auth.host_kind(), direction)
    };
    // The insteadOf prediction: `git_remote_create_anonymous`
    // applies the person's rules to the twin, and git2 0.21 cannot be
    // told to skip them, so joy asks the config what WOULD happen.
    let config = repo.config().and_then(|mut c| c.snapshot()).ok();
    let rule = |candidate: &str| -> Option<String> {
        config
            .as_ref()
            .and_then(|config| super::resolver::insteadof_rewrite(config, candidate, direction))
    };
    Ok(super::resolver::plan_with(
        &url,
        &facts,
        memory.as_ref(),
        &probe,
        auth.host_kind(),
        &rule,
    ))
}

/// This host's memory row, unless a fact it was written under changed (an agent
/// or identity appears, a key file's mtime moves). `over_ssh` says whether this
/// operation is ssh: only then the probe runs; other transports get
/// `SshProbe::empty()` with no key files, which never equals the six identity
/// files of an ssh row, so an https remote would drop the ssh remote's row.
fn fresh_memory(
    host: &str,
    probe: &super::resolver::SshProbe,
    over_ssh: bool,
) -> Option<super::resolver::HostMemory> {
    let memory = super::resolver::recall(host)?;
    if over_ssh
        && memory.state == super::resolver::TransportState::NoSshCredential
        && memory.signals != probe.signals
    {
        super::resolver::forget(host);
        return None;
    }
    Some(memory)
}

/// The `Auth` one leg contacts with: the caller's own for the
/// configured remote, and the connector's token for the twin.
fn leg_auth(auth: &Auth, leg: &Leg) -> Auth {
    match &leg.credential {
        LegCredential::Machine => auth.clone(),
        LegCredential::Token(token) => auth_of_token(token),
    }
}

/// The `Auth` of one connector token, however it reached this call: a leg's own
/// credential, or the renewed one for the same leg tried again.
fn auth_of_token(token: &super::resolver::HostToken) -> Auth {
    match token.kind {
        Some(kind) => Auth::token_for(token.token.clone(), kind),
        None => Auth::token(token.token.clone()),
    }
}

/// The remote one leg dials: the configured leg via [`contact_remote`] (ssh
/// `HostName` applies), the twin as an anonymous remote never written to
/// `.git/config`.
fn leg_remote<'r>(
    repo: &'r git2::Repository,
    leg: &Leg,
    direction: super::contact::ContactDirection,
) -> anyhow::Result<git2::Remote<'r>> {
    match leg.way {
        Way::Configured => contact_remote(repo, direction),
        Way::Twin => repo.remote_anonymous(&leg.url).map_err(err),
    }
}

/// Run one operation over the legs of its plan: at most two contacts, each with
/// its own turn of the host's budget (throttle charged per contact), the second
/// only when the first's failure may be followed.
fn over_plan<T, W>(
    repo_dir: &Path,
    auth: &Auth,
    verb: &'static str,
    direction: super::contact::ContactDirection,
    poll: bool,
    work: W,
) -> anyhow::Result<T>
where
    T: Send + 'static,
    W: FnMut(&git2::Repository, &mut git2::Remote<'_>, &Auth, &Leg) -> anyhow::Result<T>
        + Send
        + 'static,
{
    let host = super::contact::host_of(&remote_url(repo_dir).unwrap_or_default());
    let repo_dir = repo_dir.to_path_buf();
    let auth = auth.clone();
    // joy's own bound for a build whose transport has none (`super::bound`). On
    // Windows https is WinHTTP, which has an infinite receive timeout and
    // ignores both libgit2 options set by `bound_forge_waits`
    // (winhttp.c:381-382, :423, :785-786, :856), so a forge that accepts and
    // then says nothing would hold the contact for ever. Elsewhere this stands
    // behind the socket bounds; the work runs on its own thread in both cases.
    let bounded = super::bound::within_silence(&host, verb, CONTACT_BOUND, move || {
        over_plan_inner(&repo_dir, &auth, verb, direction, poll, work)
    });
    bounded.unwrap_or_else(|| Err(nobody_answered(&host, verb)))
}

/// The failure of a contact joy gave up on: the state is `offline`, because
/// nobody answered, and the detail says who decided that. The words are joy's
/// own, because libgit2 said nothing.
fn nobody_answered(host: &str, verb: &'static str) -> anyhow::Error {
    anyhow::Error::new(super::contact::ContactError {
        failure: super::contact::Failure::Offline,
        message: super::contact::Failure::Offline.sentence(host),
        detail: Some(format!(
            "joy: the {verb} was given up on after {} seconds without an answer",
            CONTACT_BOUND.as_secs()
        )),
        action: None,
        next_try: None,
        self_imposed: false,
        // nobody answered at all: no token was ever refused
        renew_hint: false,
    })
}

/// The engine asked the connector to renew a token after a 401 and joy's side
/// or the wire failed that attempt (transport failure, lock still busy after
/// one extra wait, connector unreachable). State `offline`, never
/// `needs_sign_in`: the forge refused nothing, and a failure that is not the
/// person's must not send them to a sign in door.
fn renewal_unreachable(host: &str) -> anyhow::Error {
    anyhow::Error::new(super::contact::ContactError {
        failure: super::contact::Failure::Offline,
        message: super::contact::Failure::Offline.sentence(host),
        detail: Some(format!(
            "joy: a 401 for {host} asked the forge connector for a renewal, and the renewal \
             itself could not be completed (R2, R3)"
        )),
        action: None,
        next_try: None,
        self_imposed: false,
        renew_hint: false,
    })
}

fn over_plan_inner<T>(
    repo_dir: &Path,
    auth: &Auth,
    verb: &'static str,
    direction: super::contact::ContactDirection,
    poll: bool,
    mut work: impl FnMut(&git2::Repository, &mut git2::Remote<'_>, &Auth, &Leg) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let repo = open(repo_dir).map_err(err)?;
    let plan = contact_plan(&repo, auth, direction)?;
    if !plan.notes.is_empty() {
        tracing::debug!(forge = %plan.host, why = %plan.why(), "forge transport decided");
    }
    // With no credential on either transport the probe is not run and the state
    // is `needs_sign_in`, never `no_push_rights` (Windows: WinCNG reads no
    // openssh-key-v1 file and no token exists): a probe would say "the forge
    // refuses you" to someone not signed in. Only a resolving caller has a
    // probe; others get `Plan::single` with an empty probe, because none was
    // run.
    if verb == "probe" && auth.is_local() && nothing_to_present(&plan) {
        return Err(anyhow::Error::new(super::contact::ContactError {
            failure: super::contact::Failure::NeedsSignIn,
            message: format!(
                "Not signed in to {}, so joy cannot say whether you may push.",
                super::contact::forge_name(&plan.host)
            ),
            detail: (!plan.notes.is_empty()).then(|| plan.why()),
            action: None,
            next_try: None,
            self_imposed: false,
            // no probe ran at all: nothing was ever refused
            renew_hint: false,
        }));
    }
    // The project root a renewal asks the connector under: the same one
    // `contact_plan` read `host_facts` under, so the cache a renewal writes is
    // the cache the next contact on this host reads.
    let root = repo.workdir().map(Path::to_path_buf);
    let last_leg = plan.legs.len().saturating_sub(1);
    let mut last: Option<anyhow::Error> = None;
    for (at, leg) in plan.legs.iter().enumerate() {
        let auth_for_leg = leg_auth(auth, leg);
        let (outcome, mut ssh_auth_failed, used) =
            attempt_leg(&repo, leg, &auth_for_leg, direction, verb, poll, &mut work);
        match outcome {
            Ok(value) => {
                remember_success(&plan, leg, used);
                note_token_leg_in_hand(&plan, leg);
                return Ok(value);
            }
            Err(mut e) => {
                // A token that worked before and gets a 401 on this leg earns
                // one renewal. The retry is the same leg, never the next one
                // (`may_follow` decides that), and at most once.
                if leg.credential.is_token() && super::contact::wants_retry(&e) {
                    // `leg.url`, not the configured remote: for an ssh remote
                    // with a machine leg and a twin leg,
                    // [`resolver::renew_token`] keys its cache on the twin's
                    // url, so the next `host_facts` (keyed on the configured
                    // remote) asks the connector once more. That costs one
                    // extra call, never a wrong token.
                    match super::resolver::renew_token(
                        &leg.url,
                        root.as_deref(),
                        auth.host_kind(),
                        direction,
                    ) {
                        super::resolver::Renewal::Token(token) => {
                            let renewed_auth = auth_of_token(&token);
                            let (retry, retry_ssh_failed, retry_used) = attempt_leg(
                                &repo,
                                leg,
                                &renewed_auth,
                                direction,
                                verb,
                                poll,
                                &mut work,
                            );
                            match retry {
                                Ok(value) => {
                                    remember_success(&plan, leg, retry_used);
                                    note_token_leg_in_hand(&plan, leg);
                                    return Ok(value);
                                }
                                Err(e2) => {
                                    e = e2;
                                    ssh_auth_failed = retry_ssh_failed;
                                }
                            }
                        }
                        // joy's own failure while trying to renew, never the
                        // forge's refusal, must never stand as `needs_sign_in`.
                        // The original 401 is replaced: the forge could not be
                        // reached to say either way.
                        super::resolver::Renewal::Unreachable => {
                            e = renewal_unreachable(&plan.host);
                        }
                        // A clean, definite answer that is not a token (a named
                        // refusal, nobody signed in any more, a wall): nothing
                        // this retry can use, and the original failure stands.
                        super::resolver::Renewal::NotAvailable => {}
                    }
                }
                let follow = at < last_leg
                    && may_follow(leg, ssh_auth_failed, super::contact::failure_of(&e));
                remember_failure(&plan, leg, ssh_auth_failed);
                last = Some(e);
                if !follow {
                    break;
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no remote configured")))
}

/// One contact of a leg, whichever `Auth` it carries, so a leg can be tried
/// again unchanged with a renewed credential without a second copy of the
/// throttle, the used-credential cell and the ssh refusal cell around it.
fn attempt_leg<T>(
    repo: &git2::Repository,
    leg: &Leg,
    auth_for_leg: &Auth,
    direction: super::contact::ContactDirection,
    verb: &'static str,
    poll: bool,
    work: &mut dyn FnMut(
        &git2::Repository,
        &mut git2::Remote<'_>,
        &Auth,
        &Leg,
    ) -> anyhow::Result<T>,
) -> (anyhow::Result<T>, bool, Option<&'static str>) {
    // Whatever an earlier contact on this thread left in the two cells is not
    // this leg's. The ssh refusal cell is taken here because `clone` and other
    // verbs outside a plan set it and nothing clears it, and a throttled leg
    // never enters the closure; a stale refusal would send the next operation
    // to the twin and write a 24 hour `ssh-failed` row for a host whose ssh
    // credential was never refused.
    super::resolver::took_ssh_auth_failure();
    let used: std::cell::Cell<Option<&'static str>> = std::cell::Cell::new(None);
    let outcome = {
        let used = &used;
        let contact = move || -> anyhow::Result<T> {
            take_used_credential();
            let mut remote = leg_remote(repo, leg, direction)?;
            let answer = work(repo, &mut remote, auth_for_leg, leg);
            used.set(take_used_credential());
            answer
        };
        let lane = auth_for_leg.lane();
        if poll {
            super::contact::run_poll_as(
                &leg.url,
                verb,
                auth_for_leg.credentialed(),
                lane.as_deref(),
                contact,
            )
        } else {
            super::contact::run_as(
                &leg.url,
                verb,
                auth_for_leg.credentialed(),
                lane.as_deref(),
                contact,
            )
        }
    };
    // Read before the next leg (or the retry) runs: one contact's refusal must
    // never be read as the next one's.
    let ssh_auth_failed = super::resolver::took_ssh_auth_failure();
    (outcome, ssh_auth_failed, used.get())
}

/// A leg that carried a forge token is a signed in host even if the forge never
/// asked for it (a public repository answers without a challenge, so the
/// callback never ran and "nothing was presented" was written). Left standing,
/// that puts the host in the no anonymous polling lane (once per fifteen
/// minutes) with the token in hand.
fn note_token_leg_in_hand(plan: &Plan, leg: &Leg) {
    if leg.credential.is_token() {
        super::contact::note_credential_in_hand(&plan.host, super::contact::transport_of(&leg.url));
    }
}

/// Whether this plan has any credential to present at all: every leg is the
/// configured ssh remote, and the machine holds no ssh credential for the host.
fn nothing_to_present(plan: &Plan) -> bool {
    !plan.probe.usable()
        && plan.legs.iter().all(|leg| {
            leg.way == Way::Configured
                && leg.transport == super::contact::Transport::Ssh
                && !leg.credential.is_token()
        })
}

/// Whether the next leg may be tried after this one failed. Each way is
/// followed for exactly one refusal: its credential was refused, so the other
/// transport's is worth one contact. Everything else is a verdict about this
/// operation.
///
/// - An ssh contact is followed by the twin only for the authentication class
///   failure; a DNS fault, timeout, refused host key or proxy login say nothing
///   about the ssh credential.
/// - A twin contact is followed by the configured remote only when its token
///   was refused (`needs_sign_in`: `code == Auth` on https, or status 401).
///   Otherwise the LAST leg's error would reach the person: a 403 "organisation
///   must approve Joy" as an ssh sign in prompt, a rejected ref pushed twice, a
///   fault in this checkout contacted twice.
fn may_follow(leg: &Leg, ssh_auth_failed: bool, failure: super::contact::Failure) -> bool {
    match leg.way {
        Way::Configured => leg.transport == super::contact::Transport::Ssh && ssh_auth_failed,
        Way::Twin => failure == super::contact::Failure::NeedsSignIn,
    }
}

/// Write what authenticated into joy's own state file, and never into
/// the person's `.git/config`.
fn remember_success(plan: &Plan, leg: &Leg, used: Option<&'static str>) {
    let Some(credential) = used else {
        // Nothing was handed over: a public repository answered the
        // first request. That proves nothing about a transport.
        return;
    };
    let state = match leg.way {
        Way::Configured if leg.transport == super::contact::Transport::Ssh => {
            super::resolver::TransportState::SshWorked
        }
        Way::Configured => return,
        // The twin carried it, so the ssh side is what it was: either
        // this machine has no ssh credential for the host, or the host
        // refused the one it has.
        Way::Twin if plan.probe.usable() => super::resolver::TransportState::SshFailed,
        Way::Twin => super::resolver::TransportState::NoSshCredential,
    };
    let mut memory = super::resolver::HostMemory::new(state)
        .with_credential(leg.transport, credential)
        .with_signals(plan.probe.signals.clone());
    // The shape that worked is remembered per host next to the transport
    // memory. It is a user name and never a secret.
    if let LegCredential::Token(token) = &leg.credential {
        memory.shape = Some(token_user(&plan.host, token.kind).to_string());
    }
    super::resolver::remember(&plan.host, memory);
}

/// Trigger (b): the ssh contact failed with an authentication class failure, so
/// the host is remembered as `ssh-failed` for the TTL and the next operation
/// starts at the twin.
fn remember_failure(plan: &Plan, leg: &Leg, ssh_auth_failed: bool) {
    if leg.way != Way::Configured || !ssh_auth_failed {
        return;
    }
    super::resolver::remember(
        &plan.host,
        super::resolver::HostMemory::new(super::resolver::TransportState::SshFailed)
            .with_signals(plan.probe.signals.clone()),
    );
}

/// The per-ref statuses one push came back with. Without
/// `push_update_reference` a push whose every ref was rejected returns
/// `Ok(())`: `git_push_finish` fails only when the pack cannot be unpacked
/// (push.c:537-540). A ref's name and the forge's words about it; `None` is
/// "taken".
type RefStatus = (String, Option<String>);

#[derive(Clone, Default)]
struct PushStatus(std::rc::Rc<std::cell::RefCell<Vec<RefStatus>>>);

impl PushStatus {
    /// The refs the forge accepted. Empty when the server advertised no
    /// `report-status` at all, which is "unconfirmed" and not "rejected"
    /// (smart_protocol.c:1246-1250).
    fn accepted(&self) -> Vec<String> {
        self.0
            .borrow()
            .iter()
            .filter(|(_, reason)| reason.is_none())
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// The operation's verdict: every rejection the forge named, in the forge's
    /// own words, on the detail line and nowhere else.
    fn verdict(&self, host: &str) -> anyhow::Result<()> {
        let rejected: Vec<String> = self
            .0
            .borrow()
            .iter()
            .filter_map(|(name, reason)| reason.as_ref().map(|reason| format!("{name}: {reason}")))
            .collect();
        if rejected.is_empty() {
            return Ok(());
        }
        let refs: Vec<String> = self
            .0
            .borrow()
            .iter()
            .filter(|(_, reason)| reason.is_some())
            .map(|(name, _)| name.clone())
            .collect();
        Err(anyhow::Error::new(super::contact::ContactError {
            // The forge answered, so this is not "offline" and not a refusal of
            // the login; a rejected ref is the row `error` is written for.
            failure: super::contact::Failure::Error,
            message: format!("{host} refused to update {}", refs.join(", ")),
            detail: Some(rejected.join("; ")),
            action: None,
            next_try: None,
            self_imposed: false,
            // a named ref rejection, never a 401: nothing here was refused
            renew_hint: false,
        }))
    }
}

/// The callbacks of one push: the two slots of [`Auth::callbacks`] plus the
/// per-ref status reader.
fn push_callbacks(
    auth: &Auth,
    kind: HostKind,
    source: CredSource,
) -> (git2::RemoteCallbacks<'static>, PushStatus) {
    let status = PushStatus::default();
    let mut callbacks = auth.callbacks_as(kind, source);
    let seen = status.0.clone();
    callbacks.push_update_reference(move |refname, reason| {
        seen.borrow_mut()
            .push((refname.to_string(), reason.map(str::to_string)));
        Ok(())
    });
    (callbacks, status)
}

/// Point the branch's tracking ref at what was just pushed, after a push over
/// an anonymous remote. A push over a named remote writes
/// `refs/remotes/origin/<branch>` itself (`git_remote_upload` uses the
/// configured refspecs, remote.c:2995-2997); an anonymous remote carries none
/// (remote.c:273-302), so the ahead/behind counter would freeze at "1 ahead".
/// The twin and the ssh-config rewritten address are such remotes. Force is not
/// special: libgit2's `git_push_update_tips` creates the ref with force 1 and
/// "update by push" (push.c:200-212).
fn write_tracking_ref(
    repo: &git2::Repository,
    remote: &git2::Remote<'_>,
    status: &PushStatus,
    branch: &str,
    tip: git2::Oid,
) {
    if remote.name().ok().flatten().is_some() {
        return;
    }
    let accepted = status.accepted();
    if !accepted
        .iter()
        .any(|name| name == &format!("refs/heads/{branch}"))
    {
        // Either the ref was rejected (the caller is failing already) or the
        // server advertised no `report-status`: unconfirmed, so no tracking
        // ref, and the next ls-remote establishes the truth.
        return;
    }
    let Ok(name) = tracking_ref_name(repo, branch) else {
        return;
    };
    if let Err(e) = repo.reference(&name, tip, true, "update by push") {
        tracing::debug!(error = %e, tracking = %name, "the tracking ref could not be written");
    }
}

/// The chat ref has no libgit2 tracking ref and needs none; joy keeps
/// `refs/joy/chats-remote`, written by the fetch side and set to the pushed oid
/// after a push, so the union merge reconciles against what the forge holds.
pub const CHATS_REF: &str = "refs/joy/chats";
pub const CHATS_TRACKING_REF: &str = "refs/joy/chats-remote";

fn write_chats_tracking_ref(
    repo: &git2::Repository,
    status: &PushStatus,
    refname: &str,
    tip: git2::Oid,
) {
    if refname != CHATS_REF || !status.accepted().iter().any(|name| name == CHATS_REF) {
        return;
    }
    if let Err(e) = repo.reference(CHATS_TRACKING_REF, tip, true, "update by push") {
        tracing::debug!(error = %e, "the chat tracking ref could not be written");
    }
}

/// The source for a contact that has no repository yet: a clone, where the URL
/// the caller named is the configured remote.
fn cred_source_for_url(url: &str) -> CredSource {
    let mut source = cred_source(None);
    source.configured = Some(url.to_string());
    source
}

/// A fault of libgit2 on this machine's own data (index, ref, tree, checkout).
/// It is typed, so the contact boundary keeps libgit2's words off the surface
/// when such a fault happens inside a contact.
fn err(e: git2::Error) -> anyhow::Error {
    super::contact::engine_fault("git", &e)
}

/// How much history a clone downloads. `0` is libgit2's `GIT_FETCH_DEPTH_FULL`
/// (CLI and platform); the desktop asks for `1`, as libgit2 1.9.6 has neither
/// sparse checkout nor partial clone. The local transport refuses any depth
/// ("shallow fetch is not supported by the local transport",
/// transports/local.c:310), so a clone from a local path must use
/// [`CLONE_DEPTH_FULL`].
pub const CLONE_DEPTH_FULL: i32 = 0;

/// How far a running clone has got, as libgit2 counts it (bytes and objects).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CloneProgress {
    pub received_bytes: u64,
    /// Objects the forge has sent so far, and the number it announced.
    pub received_objects: u32,
    pub total_objects: u32,
    /// Objects the indexer has written; the tail of a download that is
    /// otherwise complete.
    pub indexed_objects: u32,
}

/// Clone a forge URL into `dest` using the account token. `depth` is
/// [`CLONE_DEPTH_FULL`] or `1`. `progress` runs while the pack arrives;
/// returning `false` stops the transfer (a cancel), which is an error here.
pub fn clone(
    url: &str,
    auth: &Auth,
    dest: &Path,
    depth: i32,
    progress: &mut dyn FnMut(CloneProgress) -> bool,
) -> anyhow::Result<()> {
    clone_and(url, auth, dest, depth, &[], progress)
}

/// [`clone`] with more refs in the same contact: every pair of `extra`
/// (`src` on the forge, `dst` here). A ref the forge has not got is no fault.
pub fn clone_and(
    url: &str,
    auth: &Auth,
    dest: &Path,
    depth: i32,
    extra: &[(&str, &str)],
    progress: &mut dyn FnMut(CloneProgress) -> bool,
) -> anyhow::Result<()> {
    let refspecs: Vec<String> = extra
        .iter()
        .map(|(src, dst)| format!("+{src}:{dst}"))
        .collect();
    // The clone runs on its own thread like every contact (see [`over_plan`]);
    // every progress count crosses back to the caller's thread and the transfer
    // waits for the answer. The signature stays a plain `&mut dyn FnMut`, and
    // the contact is bounded.
    let host = super::contact::host_of(url);
    let (url_owned, auth_owned, dest_owned) = (url.to_string(), auth.clone(), dest.to_path_buf());
    let bounded = super::bound::reporting(&host, "clone", CONTACT_BOUND, progress, move |say| {
        let lane = auth_owned.lane();
        super::contact::run_as(
            &url_owned,
            "clone",
            auth_owned.credentialed(),
            lane.as_deref(),
            || {
                clone_raw(
                    &url_owned,
                    &auth_owned,
                    &dest_owned,
                    depth,
                    &refspecs,
                    &mut |count| {
                        super::bound::heartbeat();
                        // A caller that has gone away is a stop.
                        say.say(count).unwrap_or(false)
                    },
                )
            },
        )
    });
    bounded.unwrap_or_else(|| Err(nobody_answered(&host, "clone")))
}

/// A whole history clone with nobody watching, for crate tests that clone from
/// a path (the local transport refuses any depth). Depth and callback are
/// tested against an in-process server
/// (tests/end-to-end/rust/network/clone_depth_and_progress.rs).
#[cfg(test)]
fn clone_full(url: &str, auth: &Auth, dest: &Path) -> anyhow::Result<()> {
    clone(url, auth, dest, CLONE_DEPTH_FULL, &mut |_| true)
}

fn clone_raw(
    url: &str,
    auth: &Auth,
    dest: &Path,
    depth: i32,
    refspecs: &[String],
    progress: &mut dyn FnMut(CloneProgress) -> bool,
) -> anyhow::Result<()> {
    guard_transport(Some(url))?;
    std::fs::create_dir_all(dest.parent().expect("checkout dir has a parent"))?;
    // Before anything that reads git config, the proxy decision included: a
    // clone is the one verb that reaches libgit2 without `open`, and
    // `options_for` opens the default config (see `git_config_environment`).
    git_environment();
    // The proxy, before the first socket: a proxy joy cannot
    // speak to (SOCKS) is refused here by name and nothing is dialled.
    let proxy = proxy_for(url, None)?;
    let mut fetch = git2::FetchOptions::new();
    let mut callbacks = auth.callbacks(cred_source_for_url(url));
    // The transfer callback: the only place that knows how far a
    // clone has got, and the only place a cancel can stop it.
    callbacks.transfer_progress(move |stats| {
        progress(CloneProgress {
            received_bytes: stats.received_bytes() as u64,
            received_objects: stats.received_objects() as u32,
            total_objects: stats.total_objects() as u32,
            indexed_objects: stats.indexed_objects() as u32,
        })
    });
    fetch.remote_callbacks(callbacks);
    fetch.proxy_options(proxy.options());
    // `0` is libgit2's own "the whole history", so a caller that wants
    // everything sets nothing (include/git2/remote.h:771-778).
    if depth != CLONE_DEPTH_FULL {
        fetch.depth(depth);
    }
    // The same address the other verbs dial (see `contact_remote`): a
    // clone from an ssh alias reaches the `HostName` the person's ssh
    // config names, which libgit2 reads nothing of.
    let dialled = super::ssh_config::effective_url(url);
    let cloned = git2::build::RepoBuilder::new()
        .fetch_options(fetch)
        // libgit2 reads the refspecs from the configuration alone
        .remote_create(|repo, name, url| {
            let remote = repo.remote(name, url)?;
            if refspecs.is_empty() {
                return Ok(remote);
            }
            for refspec in refspecs {
                repo.remote_add_fetch(name, refspec)?;
            }
            repo.find_remote(name)
        })
        .clone(dialled.as_deref().unwrap_or(url), dest)
        .map_err(|e| contact_failed(url, super::contact::ContactDirection::Fetch, e))?;
    if dialled.is_some() {
        // The new checkout keeps the remote the caller named, not the
        // address joy dialled it at: the alias is the person's, the
        // rewrite belongs to one contact.
        cloned.remote_set_url("origin", url).map_err(err)?;
    }
    if !refspecs.is_empty() {
        let mut config = cloned.config().map_err(err)?;
        for refspec in refspecs {
            let exactly = format!("^{}$", refspec.replace('+', "\\+").replace('.', "\\."));
            config
                .remove_multivar("remote.origin.fetch", &exactly)
                .map_err(err)?;
        }
    }
    drop(cloned);
    // the clone machinery runs libgit2's update_tips once; nothing here
    // ever reads FETCH_HEAD, so the checkout starts without one
    std::fs::remove_file(dest.join(".git/FETCH_HEAD")).ok();
    Ok(())
}

/// Fetch the current branch and fast-forward to the remote state. Diverged
/// histories are an error.
pub fn pull_ff(repo_dir: &Path, auth: &Auth) -> anyhow::Result<()> {
    pull_ff_in(repo_dir, auth, CheckoutMode::Safe)
}

/// [`pull_ff`] for a checkout that belongs to joy: hand changes in the
/// way are discarded ([`ff_from_tracking_owned`]). Never call it on a
/// person's repository.
pub fn pull_ff_owned(repo_dir: &Path, auth: &Auth) -> anyhow::Result<()> {
    pull_ff_in(repo_dir, auth, CheckoutMode::Force)
}

fn pull_ff_in(repo_dir: &Path, auth: &Auth, mode: CheckoutMode) -> anyhow::Result<()> {
    let span = tracing::info_span!("git.pull_ff", repo = %repo_dir.display());
    let _s = span.enter();
    let result = pull_ff_inner(repo_dir, auth, mode);
    if let Err(e) = &result {
        // divergence is the normal case under write-behind sync: callers branch
        // on it; only real failures are errors
        if e.to_string().contains("diverged") {
            tracing::debug!(repo = %repo_dir.display(), "git pull: histories diverged");
        } else {
            tracing::error!(repo = %repo_dir.display(), error = %e, "git pull failed");
        }
    }
    result
}

fn pull_ff_inner(repo_dir: &Path, auth: &Auth, mode: CheckoutMode) -> anyhow::Result<()> {
    fetch_branch(repo_dir, auth)?;
    ff_from_tracking_in(repo_dir, mode)
}

/// The remote-tracking ref for `branch`: its configured upstream, else
/// `refs/remotes/<remote>/<branch>` for the resolved remote
/// ([`origin_or_first`]), never a hardwired "origin".
fn tracking_ref_name(repo: &git2::Repository, branch: &str) -> anyhow::Result<String> {
    if let Ok(b) = repo.find_branch(branch, git2::BranchType::Local) {
        if let Ok(upstream) = b.upstream() {
            if let Ok(name) = upstream.get().name() {
                return Ok(name.to_string());
            }
        }
    }
    let remote = origin_or_first(repo)?;
    let remote_name = remote.name().ok().flatten().unwrap_or("origin").to_string();
    Ok(format!("refs/remotes/{remote_name}/{branch}"))
}

/// The one low-level fetch: download the objects for `src` and point `dst` at
/// the advertised tip ourselves. libgit2's update_tips is never run, because it
/// truncates FETCH_HEAD unconditionally (UPDATE_FETCHHEAD only guards the
/// entries, libgit2 remote.c truncate_fetch_head). `Ok(None)` when the forge
/// does not advertise `src`.
fn download_over(
    repo: &git2::Repository,
    remote: &mut git2::Remote<'_>,
    auth: &Auth,
    kind: HostKind,
    src: &str,
    dst: &str,
) -> anyhow::Result<Option<git2::Oid>> {
    let url = remote_url_of(remote);
    let proxy = proxy_for(&url, Some(repo))?;
    // One connection for the advertisement and the download: `RemoteConnection`
    // disconnects on drop, so `git_remote_download` would reconnect and pay the
    // 401 challenge again. Downloading through `connection.remote()` saves a
    // handshake and a challenge (two HTTP requests of the host's budget).
    let mut connection = remote
        .connect_auth(
            git2::Direction::Fetch,
            Some(auth.callbacks_as(kind, cred_source(Some(repo)))),
            Some(proxy.options()),
        )
        .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?;
    // an empty advertisement (freshly created forge) is a plain empty list in
    // git2 0.21: "nothing there"
    let advertised = connection
        .list()
        // the advertisement is a forge contact like any other: its failure is
        // read by the classifier, never copied raw onto a surface
        .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?
        .iter()
        .find(|r| r.name() == src)
        .map(|r| r.oid());
    let Some(tip) = advertised else {
        return Ok(None);
    };
    let mut opts = git2::FetchOptions::new();
    opts.remote_callbacks(auth.callbacks_as(kind, cred_source(Some(repo))));
    opts.proxy_options(proxy.options());
    let refspec = format!("+{src}:{dst}");
    connection
        .remote()
        .download(&[refspec.as_str()], Some(&mut opts))
        .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?;
    drop(connection);
    repo.reference(dst, tip, true, "joy-vcs: fetch")
        .map_err(err)?;
    Ok(Some(tip))
}

/// The network half of a pull: fetch the working branch into its
/// remote-tracking ref. FETCH_HEAD is not touched (see [`download_ref`]); no
/// working tree or local branch is touched. Callers on a shared checkout hold
/// its gate. A branch gone from the forge is reported instead of a phantom
/// state.
pub fn fetch_branch(repo_dir: &Path, auth: &Auth) -> anyhow::Result<()> {
    let span = tracing::info_span!("git.fetch", repo = %repo_dir.display());
    let _s = span.enter();
    let kind = auth.host_kind();
    over_plan(
        repo_dir,
        auth,
        "fetch",
        super::contact::ContactDirection::Fetch,
        false,
        move |repo, remote, leg_auth, _leg| {
            let head = repo.head().map_err(err)?;
            let branch = head
                .shorthand()
                .map_err(|_| anyhow::anyhow!("detached HEAD"))?
                .to_string();
            let src = format!("refs/heads/{branch}");
            let dst = tracking_ref_name(repo, &branch)?;
            match download_over(repo, remote, leg_auth, kind, &src, &dst)? {
                Some(_) => Ok(()),
                None => {
                    anyhow::bail!("branch {branch} not found on the forge (renamed or deleted?)")
                }
            }
        },
    )
}

/// The branch and more refs in one contact: one connection, one advertisement,
/// one download for every refspec. The branch lands as [`fetch_branch`] puts
/// it; every pair of `extra` (`src` on the forge, `dst` here) lands as
/// [`fetch_ref`] does, and a ref the forge lacks takes its stale `dst` away.
/// Returns per pair the advertised tip, or None.
pub fn fetch_branch_and(
    repo_dir: &Path,
    auth: &Auth,
    extra: &[(&str, &str)],
) -> anyhow::Result<Vec<Option<git2::Oid>>> {
    let span = tracing::info_span!("git.fetch", repo = %repo_dir.display());
    let _s = span.enter();
    let kind = auth.host_kind();
    let extra: Vec<(String, String)> = extra
        .iter()
        .map(|(src, dst)| (src.to_string(), dst.to_string()))
        .collect();
    over_plan(
        repo_dir,
        auth,
        "fetch",
        super::contact::ContactDirection::Fetch,
        false,
        move |repo, remote, leg_auth, _leg| {
            let head = repo.head().map_err(err)?;
            let branch = head
                .shorthand()
                .map_err(|_| anyhow::anyhow!("detached HEAD"))?
                .to_string();
            let branch_src = format!("refs/heads/{branch}");
            let branch_dst = tracking_ref_name(repo, &branch)?;
            let url = remote_url_of(remote);
            let proxy = proxy_for(&url, Some(repo))?;
            let mut connection = remote
                .connect_auth(
                    git2::Direction::Fetch,
                    Some(leg_auth.callbacks_as(kind, cred_source(Some(repo)))),
                    Some(proxy.options()),
                )
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?;
            let advertised: std::collections::HashMap<String, git2::Oid> = connection
                .list()
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?
                .iter()
                .map(|r| (r.name().to_string(), r.oid()))
                .collect();
            let Some(branch_tip) = advertised.get(&branch_src).copied() else {
                anyhow::bail!("branch {branch} not found on the forge (renamed or deleted?)")
            };
            // what the forge has, in the order asked: the branch first
            let mut wanted: Vec<(String, String, git2::Oid)> =
                vec![(branch_src.clone(), branch_dst.clone(), branch_tip)];
            let mut tips = Vec::with_capacity(extra.len());
            for (src, dst) in &extra {
                let tip = advertised.get(src).copied();
                if let Some(tip) = tip {
                    wanted.push((src.clone(), dst.clone(), tip));
                }
                tips.push(tip);
            }
            let refspecs: Vec<String> = wanted
                .iter()
                .map(|(src, dst, _)| format!("+{src}:{dst}"))
                .collect();
            let refspec_strs: Vec<&str> = refspecs.iter().map(String::as_str).collect();
            let mut opts = git2::FetchOptions::new();
            opts.remote_callbacks(leg_auth.callbacks_as(kind, cred_source(Some(repo))));
            opts.proxy_options(proxy.options());
            connection
                .remote()
                .download(&refspec_strs, Some(&mut opts))
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?;
            drop(connection);
            for (_, dst, tip) in &wanted {
                repo.reference(dst, *tip, true, "joy-vcs: fetch")
                    .map_err(err)?;
            }
            // a ref the forge has not got: its tracking ref goes, like fetch_ref
            for ((_, dst), tip) in extra.iter().zip(&tips) {
                if tip.is_none() {
                    if let Ok(mut stale) = repo.find_reference(dst) {
                        stale.delete().ok();
                    }
                }
            }
            Ok(tips)
        },
    )
}

/// The checked-out branch as the forge names it (`refs/heads/<branch>`) and the
/// tracking ref its fetch lands in: what a caller needs to `ls-remote` the
/// branch and compare.
pub fn branch_refs(repo_dir: &Path) -> anyhow::Result<(String, String)> {
    let repo = open(repo_dir).map_err(err)?;
    let head = repo.head().map_err(err)?;
    let branch = head
        .shorthand()
        .map_err(|_| anyhow::anyhow!("detached HEAD"))?
        .to_string();
    Ok((
        format!("refs/heads/{branch}"),
        tracking_ref_name(&repo, &branch)?,
    ))
}

/// The tip a ref stands on in this checkout, as text; None for a ref
/// that is not there. A local read.
pub fn ref_tip(repo_dir: &Path, refname: &str) -> Option<String> {
    open(repo_dir)
        .ok()?
        .refname_to_id(refname)
        .ok()
        .map(|oid| oid.to_string())
}

/// How a branch move may treat files of the working tree that were
/// changed by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutMode {
    /// Write only the paths the move changes; a modified or untracked
    /// file the move would overwrite stops it with
    /// [`LocalChangesInTheWay`]. For a person's own repository.
    Safe,
    /// Make the working tree equal the target, discarding every change.
    /// Only where joy owns the checkout (the server's checkout, a view
    /// worktree), and always named by the caller.
    Force,
}

/// A branch move that would have overwritten local work: the paths of
/// the files in the way. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalChangesInTheWay {
    pub paths: Vec<String>,
}

impl std::fmt::Display for LocalChangesInTheWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "local changes would be overwritten: {}",
            self.paths.join(", ")
        )
    }
}

impl std::error::Error for LocalChangesInTheWay {}

/// The one way a branch moves to a commit: working tree first, ref second, so a
/// failing checkout leaves the branch where it was. The tree is checked out
/// against the tree HEAD stands on, so in [`CheckoutMode::Safe`] only the paths
/// the move changes are written and a locally modified one ends in
/// [`LocalChangesInTheWay`]. `refname` is the branch ref HEAD follows, or
/// `HEAD` when detached.
fn move_head_to(
    repo: &git2::Repository,
    refname: &str,
    target: git2::Oid,
    mode: CheckoutMode,
    log: &str,
) -> anyhow::Result<()> {
    let commit = repo.find_commit(target).map_err(err)?;
    let conflicts = std::cell::RefCell::new(Vec::<String>::new());
    let mut builder = git2::build::CheckoutBuilder::new();
    match mode {
        CheckoutMode::Safe => {
            builder.safe();
            builder.notify_on(git2::CheckoutNotificationType::CONFLICT);
            builder.notify(|_, path, _, _, _| {
                if let Some(path) = path {
                    conflicts
                        .borrow_mut()
                        .push(path.to_string_lossy().into_owned());
                }
                true
            });
        }
        CheckoutMode::Force => {
            builder.force();
        }
    }
    if let Err(e) = repo.checkout_tree(commit.as_object(), Some(&mut builder)) {
        drop(builder);
        let mut paths = conflicts.into_inner();
        if e.code() == git2::ErrorCode::Conflict || !paths.is_empty() {
            paths.sort();
            paths.dedup();
            return Err(LocalChangesInTheWay { paths }.into());
        }
        return Err(err(e));
    }
    drop(builder);
    if refname == "HEAD" {
        repo.set_head_detached(target).map_err(err)?;
    } else {
        repo.reference(refname, target, true, log).map_err(err)?;
        repo.set_head(refname).map_err(err)?;
    }
    Ok(())
}

/// Fast-forward the branch to its tracking ref in a person's repository: only
/// the paths the move changes are written; a local change in the way ends in
/// [`LocalChangesInTheWay`], nothing touched. A checkout joy owns calls
/// [`ff_from_tracking_owned`].
pub fn ff_from_tracking(repo_dir: &Path) -> anyhow::Result<()> {
    ff_from_tracking_in(repo_dir, CheckoutMode::Safe)
}

/// [`ff_from_tracking`] for a checkout that belongs to joy (server checkout,
/// platform worktree): the tree is made equal to the target and hand changes
/// are discarded, so the checkout heals itself. Never call it on a person's
/// repository.
pub fn ff_from_tracking_owned(repo_dir: &Path) -> anyhow::Result<()> {
    ff_from_tracking_in(repo_dir, CheckoutMode::Force)
}

fn ff_from_tracking_in(repo_dir: &Path, mode: CheckoutMode) -> anyhow::Result<()> {
    let repo = open(repo_dir).map_err(err)?;
    let head = repo.head().map_err(err)?;
    let branch = head
        .shorthand()
        .map_err(|_| anyhow::anyhow!("detached HEAD"))?
        .to_string();
    let tracking = repo
        .find_reference(&tracking_ref_name(&repo, &branch)?)
        .map_err(err)?;
    let remote_commit = repo.reference_to_annotated_commit(&tracking).map_err(err)?;
    let (analysis, _) = repo.merge_analysis(&[&remote_commit]).map_err(err)?;
    if analysis.is_fast_forward() {
        move_head_to(
            &repo,
            &format!("refs/heads/{branch}"),
            remote_commit.id(),
            mode,
            "joy-vcs: fast-forward",
        )?;
    } else if !analysis.is_up_to_date() {
        anyhow::bail!("local and remote histories diverged; resolve on the forge side");
    }
    Ok(())
}

/// Stage `.joy/` changes and commit them as the acting account; returns the
/// commit id, or None when the tree is clean.
pub fn commit_joy(
    repo_dir: &Path,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<Option<String>> {
    warn_about_a_missing_item(repo_dir, message);
    let repo = open(repo_dir).map_err(err)?;
    let mut status_opts = git2::StatusOptions::new();
    status_opts
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .pathspec(".joy");
    let dirty = !repo
        .statuses(Some(&mut status_opts))
        .map_err(err)?
        .is_empty();
    if !dirty {
        return Ok(None);
    }
    let mut index = repo.index().map_err(err)?;
    index
        .add_all([".joy"], git2::IndexAddOption::DEFAULT, None)
        .map_err(err)?;
    index.write().map_err(err)?;
    let parent = repo
        .head()
        .ok()
        .and_then(|h| h.target())
        .and_then(|oid| repo.find_commit(oid).ok());
    let tree_id = tree_of_scope(&repo, &index, parent.as_ref(), &[".joy"]).map_err(err)?;
    let tree = repo.find_tree(tree_id).map_err(err)?;
    let signature = signature_now(repo_dir, author_name, author_email)?;
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    let oid = repo
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .map_err(err)?;
    Ok(Some(oid.to_string()))
}

/// The tree a commit of `scope` carries: HEAD's tree with the index entries
/// under `scope` laid over it, nothing else of the index. A server checkout
/// never initialises submodules, so a tree from the whole index would turn
/// every submodule pointer back to the clone's. A path is in scope when it is a
/// scope entry or below one.
fn tree_of_scope(
    repo: &git2::Repository,
    index: &git2::Index,
    parent: Option<&git2::Commit>,
    scope: &[&str],
) -> Result<git2::Oid, git2::Error> {
    let in_scope = |path: &[u8]| {
        scope.iter().any(|spec| {
            let spec = spec.trim_end_matches('/').as_bytes();
            path == spec || (path.starts_with(spec) && path.get(spec.len()) == Some(&b'/'))
        })
    };
    // stage 0 only: a conflict is nobody's commit
    let resolved = |entry: &git2::IndexEntry| entry.flags & 0x3000 == 0;
    let mut tree = git2::Index::new()?;
    if let Some(parent) = parent {
        tree.read_tree(&parent.tree()?)?;
    }
    let replaced: Vec<String> = tree
        .iter()
        .filter(|entry| in_scope(&entry.path))
        .map(|entry| String::from_utf8_lossy(&entry.path).into_owned())
        .collect();
    for path in replaced {
        tree.remove(Path::new(&path), 0)?;
    }
    for entry in index.iter().filter(|e| resolved(e) && in_scope(&e.path)) {
        tree.add(&entry)?;
    }
    tree.write_tree_to(repo)
}

/// Ask the forge whether it would let us write, without writing: the push
/// handshake authenticates and the server advertises its refs, and no object or
/// ref is sent. A public repository can be read by anyone but written by nobody
/// without credentials, so a refusal here is the one a real push would meet.
pub fn probe_write_access(repo_dir: &Path, auth: &Auth) -> anyhow::Result<()> {
    let span = tracing::info_span!("git.probe_write", repo = %repo_dir.display());
    let _s = span.enter();
    // The probe runs on the transport that carries the credential for this
    // operation, which is the first leg of the plan: where the push would go
    // over the twin, the probe goes over the twin.
    let kind = auth.host_kind();
    over_plan(
        repo_dir,
        auth,
        "probe",
        super::contact::ContactDirection::Push,
        false,
        move |repo, remote, leg_auth, _leg| {
            let url = remote_url_of(remote);
            let proxy = proxy_for(&url, Some(repo))?;
            remote
                .connect_auth(
                    git2::Direction::Push,
                    Some(leg_auth.callbacks_as(kind, cred_source(Some(repo)))),
                    Some(proxy.options()),
                )
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Push, e))?;
            let _ = remote.disconnect();
            Ok(())
        },
    )
}

pub fn push(repo_dir: &Path, auth: &Auth) -> anyhow::Result<()> {
    let span = tracing::info_span!("git.push", repo = %repo_dir.display());
    let _s = span.enter();
    let kind = auth.host_kind();
    let result = over_plan(
        repo_dir,
        auth,
        "push",
        super::contact::ContactDirection::Push,
        false,
        move |repo, remote, leg_auth, _leg| {
            let head = repo.head().map_err(err)?;
            let branch = head
                .shorthand()
                .map_err(|_| anyhow::anyhow!("detached HEAD"))?
                .to_string();
            // Read before the push and never a precondition of it: a push
            // libgit2 refuses keeps refusing in libgit2's own words, and a
            // tracking ref is only written for a tip there really is.
            let tip = head.target();
            let url = remote_url_of(remote);
            let proxy = proxy_for(&url, Some(repo))?;
            let (callbacks, status) = push_callbacks(leg_auth, kind, cred_source(Some(repo)));
            let mut opts = git2::PushOptions::new();
            opts.remote_callbacks(callbacks);
            opts.proxy_options(proxy.options());
            let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
            remote
                .push(&[refspec.as_str()], Some(&mut opts))
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Push, e))?;
            status.verdict(&super::contact::host_of(&url))?;
            if let Some(tip) = tip {
                write_tracking_ref(repo, remote, &status, &branch, tip);
            }
            Ok(())
        },
    );
    if let Err(e) = &result {
        // some callers defer a failed push to the write-behind worker; the
        // event still carries the cause with the repo context
        tracing::error!(repo = %repo_dir.display(), error = %e, "git push failed");
    }
    result
}

// The chat semantics (adopt, fast-forward, message-union merge) live in
// joy-chat-store; these are the raw verbs it composes. They never write
// FETCH_HEAD either.

/// Fetch one ref into a local destination ref. `Ok(false)` when the forge lacks
/// the source ref (first sync, or removed); the stale destination is deleted
/// then.
pub fn fetch_ref(repo_dir: &Path, auth: &Auth, src: &str, dst: &str) -> anyhow::Result<bool> {
    let kind = auth.host_kind();
    let (src, dst) = (src.to_string(), dst.to_string());
    over_plan(
        repo_dir,
        auth,
        "fetch",
        super::contact::ContactDirection::Fetch,
        false,
        move |repo, remote, leg_auth, _leg| match download_over(
            repo, remote, leg_auth, kind, &src, &dst,
        )? {
            Some(_) => Ok(true),
            None => {
                if let Ok(mut stale) = repo.find_reference(&dst) {
                    stale.delete().ok();
                }
                Ok(false)
            }
        },
    )
}

/// Gates keyed by canonical checkout path. Created lazily and never dropped.
static CHECKOUT_GATES: std::sync::Mutex<
    Option<std::collections::HashMap<PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>,
> = std::sync::Mutex::new(None);

/// The per-checkout gate: one git actor per checkout. Every path that moves
/// refs (commits, syncs, polls) takes it first; reads stay lock-free. Per
/// process; across processes git's ref locking and the store's compare-and-swap
/// apply.
pub fn checkout_gate(repo_dir: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    let key = repo_dir
        .canonicalize()
        .unwrap_or_else(|_| repo_dir.to_path_buf());
    CHECKOUT_GATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(key)
        .or_default()
        .clone()
}

/// Push one local ref to the same name on the forge.
pub fn push_ref(repo_dir: &Path, auth: &Auth, refname: &str) -> anyhow::Result<()> {
    let kind = auth.host_kind();
    let refname = refname.to_string();
    over_plan(
        repo_dir,
        auth,
        "push",
        super::contact::ContactDirection::Push,
        false,
        move |repo, remote, leg_auth, _leg| {
            let tip = repo.refname_to_id(&refname).ok();
            let url = remote_url_of(remote);
            let proxy = proxy_for(&url, Some(repo))?;
            let (callbacks, status) = push_callbacks(leg_auth, kind, cred_source(Some(repo)));
            let mut opts = git2::PushOptions::new();
            opts.remote_callbacks(callbacks);
            opts.proxy_options(proxy.options());
            let refspec = format!("{refname}:{refname}");
            remote
                .push(&[refspec.as_str()], Some(&mut opts))
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Push, e))?;
            status.verdict(&super::contact::host_of(&url))?;
            if let Some(tip) = tip {
                write_chats_tracking_ref(repo, &status, &refname, tip);
            }
            Ok(())
        },
    )
}

/// The oid the forge holds for `refname`, without fetching: polls compare
/// hashes and fetch only on a change. `None` when the forge lacks the ref.
/// Callers hold a registered project, so the remote always advertises its
/// working branch (a fully ref-less remote trips a git2 empty-list edge). For
/// two refs use [`ls_remote_refs`].
pub fn ls_remote_ref(
    repo_dir: &Path,
    auth: &Auth,
    refname: &str,
) -> anyhow::Result<Option<String>> {
    Ok(ls_remote_refs(repo_dir, auth, &[refname])?.remove(refname))
}

/// The oids the forge holds for several refs, from one advertisement:
/// `connection.list()` returns every ref anyway, while a second call costs a
/// connection and, on a private https remote, another 401 challenge. Refs the
/// forge lacks are absent from the map.
pub fn ls_remote_refs(
    repo_dir: &Path,
    auth: &Auth,
    refnames: &[&str],
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    ls_remote_refs_over(repo_dir, auth, refnames, false)
}

/// [`ls_remote_ref`] as a poll: a contact no person asked for. The no anonymous
/// polling rule holds it back: a public https remote nobody is signed in for is
/// asked at most once per fifteen minutes per host, and the refusal says why.
pub fn ls_remote_ref_poll(
    repo_dir: &Path,
    auth: &Auth,
    refname: &str,
) -> anyhow::Result<Option<String>> {
    Ok(ls_remote_refs_poll(repo_dir, auth, &[refname])?.remove(refname))
}

/// [`ls_remote_refs`] as a poll; see [`ls_remote_ref_poll`].
pub fn ls_remote_refs_poll(
    repo_dir: &Path,
    auth: &Auth,
    refnames: &[&str],
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    ls_remote_refs_over(repo_dir, auth, refnames, true)
}

fn ls_remote_refs_over(
    repo_dir: &Path,
    auth: &Auth,
    refnames: &[&str],
    poll: bool,
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    let kind = auth.host_kind();
    let refnames: Vec<String> = refnames.iter().map(|r| r.to_string()).collect();
    over_plan(
        repo_dir,
        auth,
        "ls-remote",
        super::contact::ContactDirection::Fetch,
        poll,
        move |repo, remote, leg_auth, _leg| {
            let url = remote_url_of(remote);
            let proxy = proxy_for(&url, Some(repo))?;
            let connection = remote
                .connect_auth(
                    git2::Direction::Fetch,
                    Some(leg_auth.callbacks_as(kind, cred_source(Some(repo)))),
                    Some(proxy.options()),
                )
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?;
            let found = connection
                .list()
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?
                .iter()
                .filter(|r| refnames.iter().any(|want| want == r.name()))
                .map(|r| (r.name().to_string(), r.oid().to_string()))
                .collect();
            Ok(found)
        },
    )
}

/// Pull with a real merge: fetch, fast-forward when possible, else
/// three-way-merge. Conflicting `.joy/*.yaml` merge through joy-core's YAML
/// engine; a conflict in any other file ends with [`UnresolvedConflicts`], a
/// local change the merge would overwrite with [`LocalChangesInTheWay`].
/// Divergence is normal under write-behind, not an error. The merge commit
/// carries the acting member.
pub fn pull_merge(
    repo_dir: &Path,
    auth: &Auth,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<()> {
    // the shared fetch half: honest about a vanished branch, and it never
    // touches FETCH_HEAD
    fetch_branch(repo_dir, auth)?;
    merge_from_tracking(repo_dir, author_name, author_email)
}

/// [`pull_merge`] for a checkout that belongs to joy: a local change in the way
/// is discarded, and a conflict outside joy's own files takes the forge side.
/// Never call it on a person's repository.
pub fn pull_merge_owned(
    repo_dir: &Path,
    auth: &Auth,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<()> {
    fetch_branch(repo_dir, auth)?;
    merge_from_tracking_owned(repo_dir, author_name, author_email)
}

/// The local half of [`pull_merge`]: bring the branch to its tracking ref as
/// [`fetch_branch`] left it, fast-forward where possible, else a yaml-aware
/// three-way merge. No forge is contacted, so a caller can hold its gate for
/// this half only.
pub fn merge_from_tracking(
    repo_dir: &Path,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<()> {
    merge_from_tracking_in(repo_dir, author_name, author_email, CheckoutMode::Safe)
}

/// [`merge_from_tracking`] for a checkout that belongs to joy: hand
/// changes in the way are discarded ([`ff_from_tracking_owned`]). Never
/// call it on a person's repository.
pub fn merge_from_tracking_owned(
    repo_dir: &Path,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<()> {
    merge_from_tracking_in(repo_dir, author_name, author_email, CheckoutMode::Force)
}

fn merge_from_tracking_in(
    repo_dir: &Path,
    author_name: &str,
    author_email: &str,
    mode: CheckoutMode,
) -> anyhow::Result<()> {
    let repo = open(repo_dir).map_err(err)?;
    let head = repo.head().map_err(err)?;
    let branch = head
        .shorthand()
        .map_err(|_| anyhow::anyhow!("detached HEAD"))?
        .to_string();
    let tracking = repo
        .find_reference(&tracking_ref_name(&repo, &branch)?)
        .map_err(err)?;
    let remote_commit = repo.reference_to_annotated_commit(&tracking).map_err(err)?;
    let (analysis, _) = repo.merge_analysis(&[&remote_commit]).map_err(err)?;
    if analysis.is_up_to_date() {
        return Ok(());
    }
    if analysis.is_fast_forward() {
        move_head_to(
            &repo,
            &format!("refs/heads/{branch}"),
            remote_commit.id(),
            mode,
            "joy-vcs: fast-forward",
        )?;
        return Ok(());
    }
    let local = repo
        .find_commit(
            head.target()
                .ok_or_else(|| anyhow::anyhow!("unborn HEAD"))?,
        )
        .map_err(err)?;
    let theirs = repo.find_commit(remote_commit.id()).map_err(err)?;
    let mut index = repo.merge_commits(&local, &theirs, None).map_err(err)?;
    let policy = match mode {
        CheckoutMode::Safe => ConflictPolicy::Person,
        CheckoutMode::Force => ConflictPolicy::Owned,
    };
    resolve_joy_conflicts(&repo, &mut index, &local, &theirs, policy)?;
    let tree_id = index.write_tree_to(&repo).map_err(err)?;
    let tree = repo.find_tree(tree_id).map_err(err)?;
    let sig = signature_now(repo_dir, author_name, author_email)?;
    let merge = repo
        .commit(
            None,
            &sig,
            &sig,
            "chore: merge forge changes [no-item]",
            &tree,
            &[&local, &theirs],
        )
        .map_err(err)?;
    move_head_to(
        &repo,
        head_ref_name(&repo)?.as_str(),
        merge,
        mode,
        "joy-vcs: merge forge changes",
    )?;
    repo.cleanup_state().ok();
    Ok(())
}

/// The ref HEAD follows (`refs/heads/<branch>`), or `HEAD` when it is
/// detached.
fn head_ref_name(repo: &git2::Repository) -> anyhow::Result<String> {
    let head = repo.head().map_err(err)?;
    Ok(if repo.head_detached().map_err(err)? {
        "HEAD".to_string()
    } else {
        head.name()
            .map_err(|_| anyhow::anyhow!("unnamed HEAD"))?
            .to_string()
    })
}

/// Both sides changed the same thing where joy has no rule to merge it:
/// the paths. The merge stopped before it wrote anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedConflicts {
    pub paths: Vec<String>,
}

impl std::fmt::Display for UnresolvedConflicts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "both sides changed the same thing in: {}",
            self.paths.join(", ")
        )
    }
}

impl std::error::Error for UnresolvedConflicts {}

/// What a merge does with a conflict joy has no rule for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConflictPolicy {
    /// A person's repository: the files joy renders itself take the
    /// forge side, any other conflict ends in [`UnresolvedConflicts`].
    Person,
    /// A checkout joy owns (the server): the forge side wins, silently,
    /// so the checkout can never get stuck.
    Owned,
}

fn side_bytes(repo: &git2::Repository, entry: &Option<git2::IndexEntry>) -> Vec<u8> {
    entry
        .as_ref()
        .and_then(|e| repo.find_blob(e.id).ok())
        .map(|b| b.content().to_vec())
        .unwrap_or_default()
}

/// Resolve the conflicts of a merged `index` in place by joy's rules and return
/// the resolved paths ([`resolve_joy_conflict`]: joy YAML through the YAML
/// engine, a log united, ciphertext newer side wins). The one rule set of every
/// merge path ([`merge_from_tracking`], [`land_branch_yaml`]). A conflict in
/// any other file ends in [`UnresolvedConflicts`] listing every path; nothing
/// is written yet.
fn resolve_joy_conflicts(
    repo: &git2::Repository,
    index: &mut git2::Index,
    head: &git2::Commit<'_>,
    their: &git2::Commit<'_>,
    policy: ConflictPolicy,
) -> anyhow::Result<Vec<String>> {
    let mut resolved = Vec::new();
    if !index.has_conflicts() {
        return Ok(resolved);
    }
    let conflicts: Vec<git2::IndexConflict> = index
        .conflicts()
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let mut unresolved = Vec::new();
    for conflict in conflicts {
        let Some(path) = conflict_path(&conflict) else {
            continue;
        };
        let rule = resolve_joy_conflict(
            repo,
            &conflict,
            &path,
            head,
            their,
            policy == ConflictPolicy::Person,
        );
        let rule = match (rule, policy) {
            // a joy-owned checkout never stops: the forge side wins
            (None, ConflictPolicy::Owned) => {
                Some(if side_bytes(repo, &conflict.their).is_empty() {
                    side_bytes(repo, &conflict.our)
                } else {
                    side_bytes(repo, &conflict.their)
                })
            }
            (rule, _) => rule,
        };
        match rule {
            Some(content) => {
                let blob = repo.blob(&content).map_err(err)?;
                index.conflict_remove(Path::new(&path)).map_err(err)?;
                index.add(&index_entry(&path, blob)).map_err(err)?;
                resolved.push(path);
            }
            None => unresolved.push(path),
        }
    }
    if !unresolved.is_empty() {
        unresolved.sort();
        return Err(UnresolvedConflicts { paths: unresolved }.into());
    }
    Ok(resolved)
}

/// Initialize a bare repository on `branch` (a local stand-in forge for
/// harnesses).
pub fn init_bare(dir: &Path, branch: &str) -> anyhow::Result<()> {
    git_environment();
    let repo = git2::Repository::init_bare(dir).map_err(err)?;
    repo.set_head(&format!("refs/heads/{branch}"))
        .map_err(err)?;
    Ok(())
}

pub fn init_repo(dir: &Path, branch: &str) -> anyhow::Result<()> {
    git_environment();
    let repo = git2::Repository::init(dir).map_err(err)?;
    repo.set_head(&format!("refs/heads/{branch}"))
        .map_err(err)?;
    Ok(())
}

// They answer the way the git commands they replace do, for every caller of the
// Vcs trait.

/// Is `dir` inside a repository's working tree? A bare repository is not.
pub fn is_worktree(dir: &Path) -> bool {
    open(dir)
        .map(|repo| repo.workdir().is_some())
        .unwrap_or(false)
}

/// Initialize a repository in `dir` the way `git init` does: on the
/// person's `init.defaultBranch` when their git config names one.
pub fn init_worktree(dir: &Path) -> anyhow::Result<()> {
    git_environment();
    let mut options = git2::RepositoryInitOptions::new();
    let configured = git2::Config::open_default()
        .ok()
        .and_then(|config| config.get_string("init.defaultBranch").ok())
        .filter(|branch| !branch.trim().is_empty());
    if let Some(branch) = configured.as_deref() {
        options.initial_head(branch);
    }
    git2::Repository::init_opts(dir, &options).map_err(err)?;
    Ok(())
}

/// The person's `user.email`, answered like `git config user.email` in the
/// current directory: the repository's config when it runs inside one (local
/// over global over system), else the global and system files.
pub fn user_email() -> Option<String> {
    git_environment();
    let config = open(Path::new("."))
        .and_then(|repo| repo.config())
        .or_else(|_| git2::Config::open_default())
        .ok()?;
    config
        .get_string("user.email")
        .ok()
        .filter(|email| !email.trim().is_empty())
}

/// `user.name` and `user.email` from `dir`'s merged config (local over global
/// over system), each `None` when unset or empty. Read separately because
/// libgit2's `Repository::signature` refuses when `user.email` is missing,
/// which would lose the name used as a prefill.
pub fn user_identity(dir: &Path) -> (Option<String>, Option<String>) {
    git_environment();
    let config = match open(dir)
        .and_then(|repo| repo.config())
        .or_else(|_| git2::Config::open_default())
    {
        Ok(config) => config,
        Err(_) => return (None, None),
    };
    let value = |key: &str| {
        config
            .get_string(key)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    (value("user.name"), value("user.email"))
}

/// A value of the repository's own config file (`git config --local`).
pub fn local_config_get(dir: &Path, key: &str) -> Option<String> {
    let repo = open(dir).ok()?;
    let local = repo
        .config()
        .ok()?
        .open_level(git2::ConfigLevel::Local)
        .ok()?;
    local.get_string(key).ok()
}

/// Several values of the repository's own config file with one open of the
/// repository, in the order of `keys`; `None` when `dir` is in no working tree.
/// An open costs some three dozen file accesses.
pub fn local_config_values(dir: &Path, keys: &[&str]) -> Option<Vec<Option<String>>> {
    let repo = open(dir).ok()?;
    repo.workdir()?;
    let local = repo
        .config()
        .ok()?
        .open_level(git2::ConfigLevel::Local)
        .ok()?;
    Some(keys.iter().map(|key| local.get_string(key).ok()).collect())
}

/// Write a value into the repository's own config file
/// (`git config --local <key> <value>`).
pub fn local_config_set(dir: &Path, key: &str, value: &str) -> anyhow::Result<()> {
    let repo = open(dir).map_err(err)?;
    let mut local = repo
        .config()
        .map_err(err)?
        .open_level(git2::ConfigLevel::Local)
        .map_err(err)?;
    local.set_str(key, value).map_err(err)
}

/// Every configured remote as `(name, url)`, in the repository's order.
pub fn remotes(dir: &Path) -> Vec<(String, String)> {
    let Ok(repo) = open(dir) else {
        return Vec::new();
    };
    let Ok(names) = repo.remotes() else {
        return Vec::new();
    };
    (0..names.len())
        .filter_map(|i| {
            let name = names.get(i).ok()??;
            let remote = repo.find_remote(name).ok()?;
            let url = remote.url().ok()?.to_string();
            Some((name.to_string(), url))
        })
        .collect()
}

/// The remote joy contacts: `origin` when configured, else the first one git2
/// lists. Same rule as [`origin_or_first`], so a caller and the engine name one
/// remote; `git remote` lists alphabetically and would put `backup` before
/// `origin`.
pub fn default_remote_name(dir: &Path) -> Option<String> {
    let repo = open(dir).ok()?;
    origin_or_first(&repo)
        .ok()
        .and_then(|remote| remote.name().ok().flatten().map(str::to_string))
}

/// `path`, given relative to `dir`, as the repository sees it: relative
/// to its working tree, with forward slashes. `dir` may be a subdirectory.
fn workdir_relative(repo: &git2::Repository, dir: &Path, path: &str) -> Option<String> {
    let workdir = repo.workdir()?.canonicalize().ok()?;
    let here = dir.canonicalize().ok()?;
    let prefix = here.strip_prefix(&workdir).ok()?;
    let joined = prefix.join(path);
    Some(
        joined
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
    )
}

/// The exclude file this clone keeps for itself (`info/exclude`, shared by its
/// worktrees), and where `paths`, relative to `dir`, sit below the working tree.
pub fn exclude_file(dir: &Path, paths: &[&str]) -> Option<(std::path::PathBuf, Vec<String>)> {
    let repo = open(dir).ok()?;
    let below = paths
        .iter()
        .map(|path| workdir_relative(&repo, dir, path))
        .collect::<Option<_>>()?;
    Some((repo.commondir().join("info").join("exclude"), below))
}

/// Does a `.gitignore` rule match `path` (relative to `dir`), tracked or
/// not? `git check-ignore`'s question; errors count as not ignored.
pub fn is_ignored(dir: &Path, path: &str) -> bool {
    let Ok(repo) = open(dir) else {
        return false;
    };
    workdir_relative(&repo, dir, path)
        .and_then(|rel| repo.is_path_ignored(rel).ok())
        .unwrap_or(false)
}

/// Stage `paths` (relative to `dir`) as `git add` does: new and changed files
/// in, deleted ones out, untracked ignored ones stay out. A file is staged by
/// its own path; `git_index_add_all` and `git_index_update_all` compare the
/// whole index with the whole working tree before looking at the pathspec
/// (index.c, `index_apply_to_wd_diff`), so only a directory goes that way.
pub fn stage_paths(dir: &Path, paths: &[&str]) -> anyhow::Result<()> {
    let repo = open(dir).map_err(err)?;
    stage_in(&repo, dir, paths, Ignored::KeepsUntrackedOut).map(|_| ())
}

/// [`stage_paths`] for joy's own writes: a path a `.gitignore` rule matches is
/// left out, tracked or not, and the paths that were staged come back. This is
/// `is_ignored` and `stage_paths` over one open of the repository.
pub fn stage_unignored_paths<'p>(dir: &Path, paths: &[&'p str]) -> anyhow::Result<Vec<&'p str>> {
    let repo = open(dir).map_err(err)?;
    stage_in(&repo, dir, paths, Ignored::IsLeftOut)
}

/// What a `.gitignore` match means to [`stage_in`].
#[derive(Clone, Copy, PartialEq)]
enum Ignored {
    /// `git add`'s rule: an untracked ignored file stays out, a tracked
    /// one is updated all the same.
    KeepsUntrackedOut,
    /// joy's rule for its own writes: an ignored path is not staged at
    /// all, so an entry that should never have been tracked is not
    /// refreshed on every run.
    IsLeftOut,
}

/// Stage `paths` into the index of `repo` and write it; the paths that
/// were not left out for being ignored come back.
fn stage_in<'p>(
    repo: &git2::Repository,
    dir: &Path,
    paths: &[&'p str],
    ignored: Ignored,
) -> anyhow::Result<Vec<&'p str>> {
    let workdir = repo
        .workdir()
        .ok_or_else(|| anyhow::anyhow!("a bare repository has no working tree to stage from"))?
        .to_path_buf();
    let mut index = repo.index().map_err(err)?;
    let mut staged: Vec<&'p str> = Vec::new();
    let mut directories: Vec<String> = Vec::new();
    for &path in paths {
        let spec = workdir_relative(repo, dir, path)
            .ok_or_else(|| anyhow::anyhow!("{path} is outside the working tree"))?;
        let entry = Path::new(&spec);
        // Errors count as not ignored, so a real staging problem shows
        // in the staging itself.
        if ignored == Ignored::IsLeftOut && repo.is_path_ignored(entry).unwrap_or(false) {
            continue;
        }
        staged.push(path);
        // `symlink_metadata`, so a dangling symlink is a file that is
        // there and not a deletion.
        match std::fs::symlink_metadata(workdir.join(entry)) {
            Ok(meta) if meta.is_dir() => directories.push(spec),
            Ok(_) => {
                // A tracked file is updated whatever `.gitignore` says;
                // an untracked one only goes in when no rule matches it,
                // which `IsLeftOut` has already asked.
                let goes_in = ignored == Ignored::IsLeftOut
                    || index.get_path(entry, 0).is_some()
                    || !repo.is_path_ignored(entry).map_err(err)?;
                if goes_in {
                    index.add_path(entry).map_err(err)?;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Gone from the working tree: the entry leaves the index,
                // and so does everything beneath it if it was a directory.
                // Neither call minds a path the index never held.
                index.remove_path(entry).map_err(err)?;
                index.remove_dir(entry, 0).map_err(err)?;
            }
            Err(e) => return Err(anyhow::anyhow!("{path}: {e}")),
        }
    }
    if staged.is_empty() {
        return Ok(staged);
    }
    if !directories.is_empty() {
        index
            .add_all(directories.iter(), git2::IndexAddOption::DEFAULT, None)
            .map_err(err)?;
        index.update_all(directories.iter(), None).map_err(err)?;
    }
    index.write().map_err(err)?;
    Ok(staged)
}

/// Stage every change in the working tree, as `git add -A`: new and changed
/// files in, deleted ones out, ignored left alone. The pathspec is the whole
/// tree, wherever `dir` sits. For checkouts joy owns: in a person's checkout it
/// sweeps in whatever else lies around, so prefer [`stage_paths`]. A path an
/// external content filter governs is refused by name before the index is
/// written: libgit2 runs no filter program, so a changed `filter=lfs` asset
/// would be staged as its own bytes.
pub fn stage_all(dir: &Path) -> anyhow::Result<()> {
    let repo = open(dir).map_err(err)?;
    let mut index = repo.index().map_err(err)?;
    let filtered = std::cell::RefCell::new(Vec::new());
    // Both halves need the guard: `update_all` writes the blob of a
    // CHANGED tracked file, which is exactly the lfs asset case.
    index
        .add_all(
            ["*"],
            git2::IndexAddOption::DEFAULT,
            Some(&mut skip_filtered(&repo, &filtered)),
        )
        .map_err(err)?;
    index
        .update_all(["*"], Some(&mut skip_filtered(&repo, &filtered)))
        .map_err(err)?;
    refuse_filtered_paths(filtered.into_inner())?;
    index.write().map_err(err)
}

/// The staging callback of the sweeping verbs: skip a path an external content
/// filter governs and remember it for [`refuse_filtered_paths`]. libgit2 calls
/// it only for paths that differ from the index (index.c:3599), so an untouched
/// pointer stays as git wrote it.
fn skip_filtered<'a>(
    repo: &'a git2::Repository,
    filtered: &'a std::cell::RefCell<Vec<String>>,
) -> impl FnMut(&Path, &[u8]) -> i32 + 'a {
    move |path: &Path, _spec: &[u8]| -> i32 {
        // A path gone from the working tree is a deletion that writes no
        // content, so no filter could have rewritten it; removing the entry is
        // what `git add -A` does. Checked with `symlink_metadata`: a dangling
        // symlink counts as present.
        let present = repo
            .workdir()
            .map(|workdir| workdir.join(path).symlink_metadata().is_ok())
            .unwrap_or(true);
        if !present {
            return 0;
        }
        match external_filter(repo, path) {
            Some(filter) => {
                let named = format!("{} (filter={filter})", path.display());
                let mut list = filtered.borrow_mut();
                if !list.contains(&named) {
                    list.push(named);
                }
                1 // skip, and the refusal says why
            }
            None => 0,
        }
    }
}

/// Every local tag starting with `v` or `V`, newest first (`git tag --list
/// --sort=-v:refname`, no git process). Version order, not string order:
/// `v1.10.0` before `v1.9.0`. A name without numbers sorts among equals by
/// name, descending, as git's version sort falls back.
pub fn version_tags(dir: &Path) -> Vec<String> {
    let Ok(repo) = open(dir) else {
        return Vec::new();
    };
    let Ok(names) = repo.tag_names(None) else {
        return Vec::new();
    };
    let mut tags: Vec<String> = names
        .iter()
        .flatten()
        .flatten()
        .filter(|name| name.starts_with('v') || name.starts_with('V'))
        .map(str::to_string)
        .collect();
    tags.sort_by(|a, b| version_key(b).cmp(&version_key(a)).then_with(|| b.cmp(a)));
    tags
}

/// A tag name as the numbers git's `v:refname` sort compares: every run
/// of digits in order, so `v1.10.0` sorts above `v1.9.0`.
fn version_key(name: &str) -> Vec<u64> {
    let mut parts = Vec::new();
    let mut digits = String::new();
    for c in name.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else if !digits.is_empty() {
            parts.push(digits.parse().unwrap_or(0));
            digits.clear();
        }
    }
    if !digits.is_empty() {
        parts.push(digits.parse().unwrap_or(0));
    }
    parts
}

/// The newest `v*` tag reachable from HEAD (`git describe --tags --abbrev=0
/// --match 'v*'`), unlike [`latest_version_tag`], which ignores reachability.
pub fn describe_version_tag(dir: &Path) -> Option<String> {
    let repo = open(dir).ok()?;
    let mut options = git2::DescribeOptions::new();
    options.describe_tags().pattern("v*");
    let described = repo.describe(&options).ok()?;
    let mut format = git2::DescribeFormatOptions::new();
    format.abbreviated_size(0);
    described
        .format(Some(&format))
        .ok()
        .filter(|name| !name.is_empty())
}

/// Whether a tag names HEAD itself: `git describe --tags --exact-match
/// HEAD`, which is `--candidates=0` and nothing else.
pub fn head_is_tagged(dir: &Path) -> bool {
    let Ok(repo) = open(dir) else {
        return false;
    };
    let mut options = git2::DescribeOptions::new();
    options.describe_tags().max_candidates_tags(0);
    repo.describe(&options)
        .and_then(|described| described.format(None))
        .is_ok()
}

/// Whether the index tracks `path`, a file or a directory (`git ls-files
/// --error-unmatch -- <path>`). The match is literal: the entry itself or an
/// entry below it; a libgit2 pathspec would treat glob characters in a name
/// differently.
pub fn path_is_tracked(dir: &Path, path: &str) -> bool {
    let Ok(repo) = open(dir) else {
        return false;
    };
    let Some(rel) = workdir_relative(&repo, dir, path) else {
        return false;
    };
    let Ok(index) = repo.index() else {
        return false;
    };
    let tracked = index_paths_under(&index, &rel).next().is_some();
    tracked
}

/// The files the index tracks under `dir`, relative to it, sorted: `git
/// ls-files` asked in `dir`. joy's own bookkeeping under `.joy/` is not among
/// them.
pub fn tracked_files(dir: &Path) -> Vec<String> {
    let Ok(repo) = open(dir) else {
        return Vec::new();
    };
    let Some(prefix) = workdir_relative(&repo, dir, "") else {
        return Vec::new();
    };
    let Ok(index) = repo.index() else {
        return Vec::new();
    };
    let below = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };
    let mut files: Vec<String> = index
        .iter()
        .filter_map(|entry| {
            let path = entry_path(&entry)?;
            let name = path.to_string_lossy().replace('\\', "/");
            let rel = name.strip_prefix(&below)?;
            (!rel.starts_with(".joy/")).then(|| rel.to_string())
        })
        .collect();
    files.sort();
    files.dedup();
    files
}

/// The index entries `spec` covers, repository relative: the entry itself, plus
/// everything below it for a directory. A trailing slash is not part of the
/// entry name.
fn index_paths_under<'i>(index: &'i git2::Index, spec: &str) -> impl Iterator<Item = PathBuf> + 'i {
    let spec = spec.trim_end_matches('/').to_string();
    let below = format!("{spec}/");
    index.iter().filter_map(move |entry| {
        let path = entry_path(&entry)?;
        let name = path.to_string_lossy().replace('\\', "/");
        (name == spec || name.starts_with(&below)).then_some(path)
    })
}

/// Drop `path` from the index and leave the file on disk:
/// `git rm --cached -r -- <path>`. Answers how many entries went.
pub fn untrack_path(dir: &Path, path: &str) -> anyhow::Result<usize> {
    let repo = open(dir).map_err(err)?;
    let rel = workdir_relative(&repo, dir, path)
        .ok_or_else(|| anyhow::anyhow!("{path} is outside the working tree"))?;
    let mut index = repo.index().map_err(err)?;
    let doomed: Vec<PathBuf> = index_paths_under(&index, &rel).collect();
    for path in &doomed {
        index.remove_path(path).map_err(err)?;
    }
    if !doomed.is_empty() {
        index.write().map_err(err)?;
    }
    Ok(doomed.len())
}

/// Drop `path` from the index and from the working tree: `git rm -r
/// --ignore-unmatch -- <path>`. The file goes whether or not the index tracked
/// it.
pub fn remove_path(dir: &Path, path: &str) -> anyhow::Result<()> {
    untrack_path(dir, path)?;
    let full = dir.join(path);
    let gone = if full.is_dir() {
        std::fs::remove_dir_all(&full)
    } else {
        std::fs::remove_file(&full)
    };
    match gone {
        Ok(()) => Ok(()),
        // `--ignore-unmatch`: a path that is not there is done, not failed.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(anyhow::anyhow!("{}: {e}", full.display())),
    }
}

/// The commit time of `rev` in seconds since the epoch:
/// `git log -1 --format=%ct <rev>`. `None` when the rev does not
/// resolve or `dir` is no checkout.
pub fn commit_unix_time(dir: &Path, rev: &str) -> Option<i64> {
    let rev = rev.trim();
    if rev.is_empty() {
        return None;
    }
    let repo = open(dir).ok()?;
    let object = repo.revparse_single(rev).ok()?;
    let seconds = object.peel_to_commit().ok()?.time().seconds();
    Some(seconds)
}

/// The paths the index adds, changes or renames against HEAD (`git diff
/// --cached --name-only --diff-filter=ACMR`), repository relative, in diff
/// order. A repository with no commit compares against the empty tree.
pub fn staged_paths(dir: &Path) -> Vec<String> {
    let Ok(repo) = open(dir) else {
        return Vec::new();
    };
    let head = repo.head().ok().and_then(|head| head.peel_to_tree().ok());
    let Ok(diff) = repo.diff_tree_to_index(head.as_ref(), None, None) else {
        return Vec::new();
    };
    diff.deltas()
        .filter(|delta| {
            matches!(
                delta.status(),
                git2::Delta::Added
                    | git2::Delta::Modified
                    | git2::Delta::Renamed
                    | git2::Delta::Copied
            )
        })
        .filter_map(|delta| {
            delta
                .new_file()
                .path()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
        })
        .filter(|path| !path.is_empty())
        .collect()
}

/// Is `dir` itself a repository, bare or the top of a working tree? Unlike
/// the discovering open the other verbs use, a directory that merely lies
/// inside some repository is not one.
pub fn is_repository(dir: &Path) -> bool {
    git_environment();
    git2::Repository::open(dir).is_ok()
}

/// The branch HEAD names in the repository at `dir`, also when it has no
/// commit yet (an empty repository's default branch).
pub fn head_branch(dir: &Path) -> Option<String> {
    git_environment();
    let repo = git2::Repository::open(dir).ok()?;
    let head = repo.find_reference("HEAD").ok()?;
    let target = head.symbolic_target().ok()??.to_string();
    target.strip_prefix("refs/heads/").map(String::from)
}

/// Every file path in the tree at `refname`, sorted; empty when the ref has
/// no commit (an empty repository). The local counterpart of a forge
/// plugin's `files` answer.
pub fn tree_paths(dir: &Path, refname: &str) -> Vec<String> {
    let Ok(repo) = open(dir) else {
        return Vec::new();
    };
    let Some(tree) = repo
        .find_reference(refname)
        .ok()
        .and_then(|r| r.peel_to_tree().ok())
    else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    let _ = tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
        if entry.kind() == Some(git2::ObjectType::Blob) {
            if let Ok(name) = entry.name() {
                paths.push(format!("{root}{name}"));
            }
        }
        git2::TreeWalkResult::Ok
    });
    paths.sort();
    paths
}

/// Point an unborn HEAD at `branch`: a clone of an empty repository has no
/// branch yet, and its first commit must land on the one the forge names
/// as the default. A HEAD that already has a commit is left alone.
pub fn set_unborn_branch(dir: &Path, branch: &str) -> anyhow::Result<()> {
    let repo = open(dir).map_err(err)?;
    if repo.head().is_ok() {
        return Ok(());
    }
    repo.set_head(&format!("refs/heads/{branch}")).map_err(err)
}

/// Commit exactly what the index holds, as `author`. It commits the whole
/// index, so it belongs to a host that staged what it wanted. A path an
/// external content filter governs is refused by name wherever its entry came
/// from, even a pointer git's own filter wrote correctly: joy cannot tell the
/// two apart, and its sentence ("commit them with git") is right for both.
pub fn commit_index(
    repo_dir: &Path,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<String> {
    let repo = open(repo_dir).map_err(err)?;
    let mut index = repo.index().map_err(err)?;
    let signature = signature_now(repo_dir, author_name, author_email)?;
    let parent = repo
        .head()
        .ok()
        .and_then(|h| h.target())
        .and_then(|oid| repo.find_commit(oid).ok());
    refuse_filtered_staged_paths(&repo, &index, parent.as_ref())?;
    let tree_id = index.write_tree().map_err(err)?;
    let tree = repo.find_tree(tree_id).map_err(err)?;
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    let oid = repo
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .map_err(err)?;
    Ok(oid.to_string())
}

/// The commit joy writes for itself after a command (`auto_git_post_command`),
/// scoped to the paths joy wrote: the parent's tree with the entries under
/// `pathspecs` replaced by the index's, so a person's half finished `git add
/// -p` is neither swept in nor able to hide joy's change. No pre-commit hook
/// runs, so the rule lives here. `Ok(None)` when that tree equals the parent's.
/// A pathspec is a literal path relative to the repository root, covering
/// everything below a directory; never a glob.
pub fn commit_index_paths(
    repo_dir: &Path,
    pathspecs: &[String],
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<Option<String>> {
    let repo = open(repo_dir).map_err(err)?;
    let index = repo.index().map_err(err)?;
    if index.has_conflicts() {
        anyhow::bail!("the index has unresolved conflicts");
    }
    let parent = repo
        .head()
        .ok()
        .and_then(|h| h.target())
        .and_then(|oid| repo.find_commit(oid).ok());

    // Start from what is committed, so every path outside the scope is
    // exactly what the parent had, whatever the index says about it.
    let mut scoped = git2::Index::new().map_err(err)?;
    if let Some(parent) = &parent {
        scoped
            .read_tree(&parent.tree().map_err(err)?)
            .map_err(err)?;
    }
    let in_scope = |path: &str| {
        pathspecs
            .iter()
            .any(|spec| path == spec || path.starts_with(&format!("{spec}/")))
    };
    // Drop the scope from the snapshot (this is what commits a deletion),
    // then take it back from the index.
    let doomed: Vec<PathBuf> = scoped
        .iter()
        .filter_map(|entry| entry_path(&entry))
        .filter(|path| in_scope(&path.to_string_lossy()))
        .collect();
    for path in doomed {
        scoped.remove_path(&path).map_err(err)?;
    }
    for entry in index.iter() {
        let Some(path) = entry_path(&entry) else {
            continue;
        };
        if in_scope(&path.to_string_lossy()) {
            scoped.add(&entry).map_err(err)?;
        }
    }

    let tree_id = scoped.write_tree_to(&repo).map_err(err)?;
    if parent.as_ref().map(|p| p.tree_id()) == Some(tree_id) {
        return Ok(None);
    }
    let tree = repo.find_tree(tree_id).map_err(err)?;
    let signature = signature_now(repo_dir, author_name, author_email)?;
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    let oid = repo
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .map_err(err)?;
    Ok(Some(oid.to_string()))
}

/// The path of an index entry as a path, or `None` for a name no
/// filesystem on this machine could hold anyway.
fn entry_path(entry: &git2::IndexEntry) -> Option<PathBuf> {
    std::str::from_utf8(&entry.path).ok().map(PathBuf::from)
}

pub fn add_remote(dir: &Path, name: &str, url: &str) -> anyhow::Result<()> {
    let repo = open(dir).map_err(err)?;
    repo.remote(name, url).map_err(err)?;
    Ok(())
}

/// The file's content at `refname` (harness verification).
pub fn blob_at(dir: &Path, refname: &str, path: &str) -> Option<String> {
    let repo = open(dir).ok()?;
    let commit = repo.find_reference(refname).ok()?.peel_to_commit().ok()?;
    let entry = commit.tree().ok()?.get_path(Path::new(path)).ok()?;
    let blob = repo.find_blob(entry.id()).ok()?;
    Some(String::from_utf8_lossy(blob.content()).to_string())
}

/// Every path `refname` changed relative to its merge-base with
/// `base_refname` (harness verification).
pub fn changed_paths_between(
    dir: &Path,
    base_refname: &str,
    refname: &str,
) -> anyhow::Result<Vec<String>> {
    let repo = open(dir).map_err(err)?;
    let base_tip = repo
        .find_reference(base_refname)
        .map_err(err)?
        .peel_to_commit()
        .map_err(err)?
        .id();
    let tip = repo
        .find_reference(refname)
        .map_err(err)?
        .peel_to_commit()
        .map_err(err)?
        .id();
    let base = repo.merge_base(base_tip, tip).map_err(err)?;
    let base_tree = repo.find_commit(base).map_err(err)?.tree().map_err(err)?;
    let tip_tree = repo.find_commit(tip).map_err(err)?.tree().map_err(err)?;
    let diff = repo
        .diff_tree_to_tree(Some(&base_tree), Some(&tip_tree), None)
        .map_err(err)?;
    let mut paths = Vec::new();
    for delta in diff.deltas() {
        for f in [delta.new_file().path(), delta.old_file().path()]
            .into_iter()
            .flatten()
        {
            let p = f.display().to_string();
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
    }
    Ok(paths)
}

/// Stage everything and commit it (seeding and harness use; product writes use
/// [`commit_joy`] / [`commit_all`], which respect the `.joy` boundary). Only
/// for a checkout joy owns: in a person's it sweeps up whatever lies around. A
/// path an external content filter governs is refused by name, as libgit2 runs
/// no filter program.
pub fn commit_everything(
    repo_dir: &Path,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<String> {
    warn_about_a_missing_item(repo_dir, message);
    let repo = open(repo_dir).map_err(err)?;
    let mut index = repo.index().map_err(err)?;
    let filtered = std::cell::RefCell::new(Vec::new());
    index
        .add_all(
            ["."],
            git2::IndexAddOption::DEFAULT,
            Some(&mut skip_filtered(&repo, &filtered)),
        )
        .map_err(err)?;
    refuse_filtered_paths(filtered.into_inner())?;
    index.write().map_err(err)?;
    let tree_id = index.write_tree().map_err(err)?;
    let tree = repo.find_tree(tree_id).map_err(err)?;
    let sig = signature_now(repo_dir, author_name, author_email)?;
    let parent = repo
        .head()
        .ok()
        .and_then(|h| h.target())
        .and_then(|o| repo.find_commit(o).ok());
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    let oid = repo
        .commit(Some("HEAD"), &sig, &sig, message, &tree, &parents)
        .map_err(err)?;
    Ok(oid.to_string())
}

/// Whether any path (untracked included) differs from HEAD: the volume GC's
/// conservative dirt check. Unreadable answers dirty: never delete on doubt.
pub fn worktree_dirty(repo_dir: &Path) -> bool {
    let Ok(repo) = open(repo_dir) else {
        return true;
    };
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    repo.statuses(Some(&mut opts))
        .map(|s| !s.is_empty())
        .unwrap_or(true)
}

/// Changed paths under `.joy/` (worktree or index), untracked included.
pub fn joy_dirty_paths(repo_dir: &Path) -> anyhow::Result<Vec<String>> {
    let repo = open(repo_dir).map_err(err)?;
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .pathspec(".joy");
    let statuses = repo.statuses(Some(&mut opts)).map_err(err)?;
    Ok(statuses
        .iter()
        .filter_map(|entry| entry.path().ok().map(str::to_string))
        .collect())
}

/// The dirty `.joy/` paths with their status flags: the change fingerprint the
/// app's debounce uses (a status change without a path change must still arm
/// it).
pub fn joy_dirty_fingerprint(repo_dir: &Path) -> Vec<String> {
    let Ok(repo) = open(repo_dir) else {
        return Vec::new();
    };
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .pathspec(".joy");
    let Ok(statuses) = repo.statuses(Some(&mut opts)) else {
        return Vec::new();
    };
    statuses
        .iter()
        .filter_map(|e| e.path().ok().map(|p| format!("{}:{:?}", p, e.status())))
        .collect()
}

/// Every path of a checkout that differs from HEAD, untracked included and
/// ignored left out, with what the file holds now (`gone` for a missing file).
/// Two pictures around a write name the paths it changed: a path new in the
/// second, or holding something else; staging alone changes nothing. An
/// unreadable repository gives an empty picture.
pub fn checkout_picture(repo_dir: &Path) -> std::collections::BTreeMap<String, String> {
    let mut picture = std::collections::BTreeMap::new();
    let Ok(repo) = open(repo_dir) else {
        return picture;
    };
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    let Ok(statuses) = repo.statuses(Some(&mut opts)) else {
        return picture;
    };
    let workdir = repo.workdir().unwrap_or(repo_dir).to_path_buf();
    for entry in statuses.iter() {
        let Ok(path) = entry.path() else {
            continue;
        };
        let holds = git2::Oid::hash_file(git2::ObjectType::Blob, workdir.join(path))
            .map(|oid| oid.to_string())
            .unwrap_or_else(|_| "gone".to_string());
        picture.insert(path.to_string(), holds);
    }
    picture
}

/// The files below `paths` (relative to `dir`) that the index does not hold,
/// ignored ones included, named from the top of the working tree.
pub fn untracked_under(dir: &Path, paths: &[&str]) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let present: Vec<&&str> = paths.iter().filter(|p| dir.join(p).exists()).collect();
    if present.is_empty() {
        return out;
    }
    let Ok(repo) = open(dir) else {
        return out;
    };
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(true)
        .recurse_ignored_dirs(true)
        .disable_pathspec_match(true);
    for path in present {
        let Some(below) = workdir_relative(&repo, dir, path) else {
            return out;
        };
        opts.pathspec(below);
    }
    let Ok(statuses) = repo.statuses(Some(&mut opts)) else {
        return out;
    };
    for entry in statuses.iter() {
        let untracked = git2::Status::IGNORED | git2::Status::WT_NEW;
        if let (true, Ok(path)) = (entry.status().intersects(untracked), entry.path()) {
            out.insert(path.to_string());
        }
    }
    out
}

/// The commit signature of the acting member: the one place that decides what
/// git2 stamps on a commit joy writes. `project` decides the rule, not the
/// shape of `member`: an address handed in an anonymous project is resolved to
/// its opaque id before signing.
///
/// * Open mode: the e-mail is the member id (the address); the name is
///   `config_name` when git config is established to map to this member, else
///   the member id. joy never signs with a name it cannot attribute.
/// * Anonymous mode: the opaque `m-<id>` in both fields, never the address or a
///   person's name. An address the project cannot map is refused.
/// * Both fields are non-empty (`git_signature_new` refuses empty ones); with
///   no known member the caller gets the typed error.
pub fn member_signature(
    project: Option<&crate::model::project::Project>,
    member: &str,
    config_name: Option<&str>,
) -> Result<(String, String), crate::error::JoyError> {
    let member = member.trim();
    if member.is_empty() {
        return Err(crate::error::JoyError::UnknownActingMember);
    }
    let anonymous =
        project.is_some_and(|p| p.privacy_mode() == crate::model::project::PrivacyMode::Anonymous);
    // The at-rest key of this member in THIS project: the map key when the
    // caller already had one, else the key the address resolves to.
    let key = project.and_then(|p| {
        p.member_by_key(member)
            .is_some()
            .then(|| member.to_string())
            .or_else(|| crate::privacy::member_key_for_email(p, member))
    });
    let key = match key {
        Some(key) => key,
        // An anonymous project that cannot name this member must not fall
        // back to what it was handed: that string is an address.
        None if anonymous => return Err(crate::error::JoyError::UnknownActingMember),
        None => member.to_string(),
    };
    if anonymous || crate::member_id::is_opaque_member_id(&key) {
        return Ok((key.clone(), key));
    }
    let name = config_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&key);
    Ok((name.to_string(), key))
}

/// The one way joy builds a `git2::Signature`: every commit, tag and merge goes
/// through here. It applies [`member_signature`] against the project in
/// `repo_dir`: both strings non-empty (signature.c:68-99), an anonymous project
/// signs with the opaque id whether given id or address, and no member gives
/// the typed `UnknownActingMember` instead of libgit2's "failed to parse
/// signature".
fn signature_now(
    repo_dir: &Path,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<git2::Signature<'static>> {
    let project = crate::store::load_project(repo_dir).ok();
    let (name, email) = member_signature(project.as_ref(), author_email, Some(author_name))?;
    git2::Signature::now(&name, &email).map_err(err)
}

/// Prefill only: the identity the repository's git config carries, a suggestion
/// for a mask and never a commit identity or member key; a commit is signed for
/// the acting member, and a project may have no git config.
pub fn repo_identity(repo_dir: &Path) -> anyhow::Result<(String, String)> {
    let repo = open(repo_dir).map_err(err)?;
    let sig = repo.signature().map_err(|e| {
        anyhow::anyhow!(
            "git identity missing (user.name/user.email): {}",
            e.message()
        )
    })?;
    Ok((
        sig.name().unwrap_or_default().to_string(),
        sig.email().unwrap_or_default().to_string(),
    ))
}

/// Local branch names, plus remote branches without a local counterpart
/// (shown checkout-able in a dropdown).
pub fn branch_names(repo_dir: &Path) -> Vec<String> {
    let Ok(repo) = open(repo_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    if let Ok(branches) = repo.branches(Some(git2::BranchType::Local)) {
        for (branch, _) in branches.flatten() {
            if let Ok(Some(name)) = branch.name() {
                names.push(name.to_string());
            }
        }
    }
    if let Ok(branches) = repo.branches(Some(git2::BranchType::Remote)) {
        for (branch, _) in branches.flatten() {
            if let Ok(Some(full)) = branch.name() {
                let short = full.split_once('/').map(|(_, b)| b).unwrap_or(full);
                if short != "HEAD" && !names.iter().any(|n| n == short) {
                    names.push(short.to_string());
                }
            }
        }
    }
    names.sort();
    names
}

/// The forge's branch names as the clone knows them: the remote-tracking refs
/// without HEAD. The list a member chooses a branch from; local-only branches
/// (a job's working branches) are not on it.
pub fn remote_branch_names(repo_dir: &Path) -> Vec<String> {
    let Ok(repo) = open(repo_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    if let Ok(branches) = repo.branches(Some(git2::BranchType::Remote)) {
        for (branch, _) in branches.flatten() {
            if let Ok(Some(full)) = branch.name() {
                let short = full.split_once('/').map(|(_, b)| b).unwrap_or(full);
                if short != "HEAD" && !names.iter().any(|n| n == short) {
                    names.push(short.to_string());
                }
            }
        }
    }
    names.sort();
    names
}

/// The URL of the remote joy actually contacts: `origin`, or the first
/// configured one ([`origin_or_first`]). Forge detection lives with the caller.
pub fn remote_url(repo_dir: &Path) -> Option<String> {
    let repo = open(repo_dir).ok()?;
    let remote = origin_or_first(&repo).ok()?;
    remote.url().ok().map(|u| u.to_string())
}

/// The oid a ref points at, as hex; `None` when absent or unborn.
pub fn ref_oid(repo_dir: &Path, refname: &str) -> Option<String> {
    let repo = open(repo_dir).ok()?;
    repo.refname_to_id(refname).ok().map(|o| o.to_string())
}

/// HEAD's commit oid; `None` on an unborn branch.
pub fn head_oid(repo_dir: &Path) -> Option<String> {
    let repo = open(repo_dir).ok()?;
    let oid = repo.head().ok()?.target().map(|o| o.to_string());
    oid
}

/// The author e-mail of the checkout's HEAD commit: the fallback merge author
/// for leftover dirt whose writer is unknown (commits found ahead after a
/// restart); the merge finishes that member's delivery.
pub fn head_author(repo_dir: &Path) -> Option<String> {
    let repo = open(repo_dir).ok()?;
    let head = repo.head().ok()?.peel_to_commit().ok()?;
    let email = head.author().email().ok().map(|e| e.to_string());
    email
}

/// The commit time of the checkout's HEAD, in seconds since the epoch: when the
/// project last changed, for the platform's project list.
pub fn head_time(repo_dir: &Path) -> Option<i64> {
    let repo = open(repo_dir).ok()?;
    let head = repo.head().ok()?.peel_to_commit().ok()?;
    let seconds = head.time().seconds();
    Some(seconds)
}

/// Local commits not on the remote-tracking branch and vice versa, as of the
/// last fetch.
pub fn ahead_behind(repo_dir: &Path) -> anyhow::Result<(u32, u32)> {
    let repo = open(repo_dir).map_err(err)?;
    let head = repo.head().map_err(err)?;
    let branch = head
        .shorthand()
        .map_err(|_| anyhow::anyhow!("detached HEAD"))?
        .to_string();
    let local = head
        .target()
        .ok_or_else(|| anyhow::anyhow!("unborn HEAD"))?;
    let upstream = match tracking_ref_name(&repo, &branch)
        .ok()
        .and_then(|name| repo.refname_to_id(&name).ok())
    {
        Some(oid) => oid,
        None => return Ok((0, 0)),
    };
    let (ahead, behind) = repo.graph_ahead_behind(local, upstream).map_err(err)?;
    Ok((ahead as u32, behind as u32))
}

/// Stage the given pathspecs (relative to the repo root) and commit them as the
/// acting account; returns the commit id, or None when nothing under them
/// changed. Unlike [`commit_joy`] it stages arbitrary paths: `joy release bump`
/// patches version files outside `.joy/`.
pub fn commit_paths(
    repo_dir: &Path,
    pathspecs: &[String],
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<Option<String>> {
    warn_about_a_missing_item(repo_dir, message);
    let repo = open(repo_dir).map_err(err)?;
    let mut index = repo.index().map_err(err)?;
    index
        .add_all(pathspecs, git2::IndexAddOption::DEFAULT, None)
        .map_err(err)?;
    index.write().map_err(err)?;
    let parent = repo
        .head()
        .ok()
        .and_then(|h| h.target())
        .and_then(|oid| repo.find_commit(oid).ok());
    let scope: Vec<&str> = pathspecs.iter().map(String::as_str).collect();
    let tree_id = tree_of_scope(&repo, &index, parent.as_ref(), &scope).map_err(err)?;
    if parent.as_ref().map(|p| p.tree_id()) == Some(tree_id) {
        return Ok(None);
    }
    let tree = repo.find_tree(tree_id).map_err(err)?;
    let signature = signature_now(repo_dir, author_name, author_email)?;
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    let oid = repo
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .map_err(err)?;
    Ok(Some(oid.to_string()))
}

/// Create an annotated tag on HEAD (the release record's tag), replacing an
/// existing tag of the same name.
pub fn tag_annotated(
    repo_dir: &Path,
    name: &str,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<()> {
    let repo = open(repo_dir).map_err(err)?;
    let head = repo.head().map_err(err)?.peel_to_commit().map_err(err)?;
    let signature = signature_now(repo_dir, author_name, author_email)?;
    repo.tag(name, head.as_object(), &signature, message, true)
        .map_err(err)?;
    Ok(())
}

/// Create a lightweight tag on HEAD, replacing one of the same name.
pub fn tag_lightweight(repo_dir: &Path, name: &str) -> anyhow::Result<()> {
    let repo = open(repo_dir).map_err(err)?;
    let head = repo.head().map_err(err)?.peel_to_commit().map_err(err)?;
    repo.tag_lightweight(name, head.as_object(), true)
        .map_err(err)?;
    Ok(())
}

pub fn push_tag(repo_dir: &Path, auth: &Auth, tag: &str) -> anyhow::Result<()> {
    let kind = auth.host_kind();
    let tag = tag.to_string();
    over_plan(
        repo_dir,
        auth,
        "push",
        super::contact::ContactDirection::Push,
        false,
        move |repo, remote, leg_auth, _leg| {
            let url = remote_url_of(remote);
            let proxy = proxy_for(&url, Some(repo))?;
            let (callbacks, status) = push_callbacks(leg_auth, kind, cred_source(Some(repo)));
            let mut opts = git2::PushOptions::new();
            opts.remote_callbacks(callbacks);
            opts.proxy_options(proxy.options());
            let refspec = format!("refs/tags/{tag}:refs/tags/{tag}");
            remote
                .push(&[refspec.as_str()], Some(&mut opts))
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Push, e))?;
            status.verdict(&super::contact::host_of(&url))
        },
    )
}

/// Push every local tag to the forge, as `git push --tags` does: one refspec,
/// one connection, whatever the tags are called.
pub fn push_all_tags(repo_dir: &Path, auth: &Auth) -> anyhow::Result<()> {
    let kind = auth.host_kind();
    over_plan(
        repo_dir,
        auth,
        "push",
        super::contact::ContactDirection::Push,
        false,
        move |repo, remote, leg_auth, _leg| {
            let url = remote_url_of(remote);
            let proxy = proxy_for(&url, Some(repo))?;
            let (callbacks, status) = push_callbacks(leg_auth, kind, cred_source(Some(repo)));
            let mut opts = git2::PushOptions::new();
            opts.remote_callbacks(callbacks);
            opts.proxy_options(proxy.options());
            remote
                .push(&["refs/tags/*:refs/tags/*"], Some(&mut opts))
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Push, e))?;
            status.verdict(&super::contact::host_of(&url))
        },
    )
}

/// The newest local `v*` version tag by semver order, or None (no tags, or not
/// a git repo).
pub fn latest_version_tag(repo_dir: &Path) -> Option<String> {
    let repo = open(repo_dir).ok()?;
    let names = repo.tag_names(Some("v*")).ok()?;
    let mut versions: Vec<(Vec<u64>, String)> = names
        .iter()
        .flatten()
        .flatten()
        .filter_map(|name| {
            let nums: Vec<u64> = name
                .trim_start_matches('v')
                .split('.')
                .map(|part| {
                    part.chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                        .parse()
                        .unwrap_or(0)
                })
                .collect();
            (nums.len() == 3).then(|| (nums, name.to_string()))
        })
        .collect();
    versions.sort();
    versions.pop().map(|(_, name)| name)
}

/// Create a linked git worktree of the project checkout on a fresh branch
/// (the Job Container works here; it shares the checkout's object database).
/// Returns the worktree directory.
pub fn create_worktree(
    repo_dir: &Path,
    worktree_name: &str,
    branch: &str,
    worktree_path: &Path,
) -> anyhow::Result<PathBuf> {
    let repo = open(repo_dir).map_err(err)?;
    let head = repo.head().map_err(err)?.peel_to_commit().map_err(err)?;
    if repo.find_branch(branch, git2::BranchType::Local).is_err() {
        repo.branch(branch, &head, false).map_err(err)?;
    }
    let reference = repo
        .find_reference(&format!("refs/heads/{branch}"))
        .map_err(err)?;
    let mut opts = git2::WorktreeAddOptions::new();
    opts.reference(Some(&reference));
    repo.worktree(worktree_name, worktree_path, Some(&opts))
        .map_err(|e| anyhow::anyhow!("worktree add failed: {}", e.message()))?;
    Ok(worktree_path.to_path_buf())
}

/// Stage every change in the worktree except `.joy/` and commit as the AI
/// member; None when nothing is left. It is the fallback for work an agent left
/// uncommitted; item state never rides a job branch, so `.joy` is excluded (a
/// `.joy` change the agent staged is unstaged first). Only for a checkout joy
/// owns (the platform's job worktree). A path an external content filter
/// governs is left out and named in the log, not refused: libgit2 runs no
/// filter program, but nobody can act on a refusal here and aborting would
/// discard the agent's other paths. [`commit_everything`] and [`commit_index`]
/// keep the refusal.
pub fn commit_all(
    worktree_dir: &Path,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<Option<String>> {
    warn_about_a_missing_item(worktree_dir, message);
    let repo = open(worktree_dir).map_err(err)?;
    let parent = repo
        .head()
        .ok()
        .and_then(|h| h.target())
        .and_then(|oid| repo.find_commit(oid).ok());
    // Unstage anything the agent staged under .joy (git add without commit),
    // so the fallback tree below cannot carry it.
    if let Some(p) = &parent {
        repo.reset_default(Some(p.as_object()), [".joy"]).ok();
    }
    let mut index = repo.index().map_err(err)?;
    let filtered = std::cell::RefCell::new(Vec::new());
    index
        .add_all(
            ["*"],
            git2::IndexAddOption::DEFAULT,
            Some(&mut |path: &Path, _spec: &[u8]| -> i32 {
                if path.starts_with(".joy") {
                    return 1; // skip: item state never rides the job branch
                }
                match external_filter(&repo, path) {
                    Some(filter) => {
                        filtered
                            .borrow_mut()
                            .push(format!("{} (filter={filter})", path.display()));
                        1 // skip, and the refusal below says why
                    }
                    None => 0,
                }
            }),
        )
        .map_err(err)?;
    // Skipped and said, not refused (see this function's doc); the job's log is
    // where a platform host says it.
    let skipped = filtered.into_inner();
    if !skipped.is_empty() {
        tracing::warn!(
            paths = %skipped.join(", "),
            "left out of this commit: joy's git engine runs no external content filter"
        );
    }
    index.write().map_err(err)?;
    let tree_id = index.write_tree().map_err(err)?;
    if parent.as_ref().map(|p| p.tree_id()) == Some(tree_id) {
        return Ok(None); // nothing but (excluded) .joy noise changed
    }
    let tree = repo.find_tree(tree_id).map_err(err)?;
    let signature = signature_now(worktree_dir, author_name, author_email)?;
    let parents: Vec<&git2::Commit> = parent.iter().collect();
    let oid = repo
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .map_err(err)?;
    Ok(Some(oid.to_string()))
}

pub fn push_branch(worktree_dir: &Path, auth: &Auth) -> anyhow::Result<()> {
    push(worktree_dir, auth)
}

pub fn prune_worktree(repo_dir: &Path, worktree_name: &str, worktree_path: &Path) {
    std::fs::remove_dir_all(worktree_path).ok();
    if let Ok(repo) = open(repo_dir) {
        if let Ok(wt) = repo.find_worktree(worktree_name) {
            // best effort by contract: a stale registration only blocks the
            // next create_worktree, but the cause belongs in the log
            if let Err(e) = wt.prune(Some(git2::WorktreePruneOptions::new().valid(true))) {
                tracing::warn!(worktree = %worktree_name, error = %e.message(),
                    "worktree registration prune failed");
            }
        }
    }
}

// jobs/<job-id>/joywork is the agent's item-state surface: a git2 worktree of
// the project checkout at main's tip. main is already checked out in the
// platform checkout and a branch cannot be checked out twice, so it sits on a
// per-job local branch `joy/jobwork/<job-id>` forked at main's tip (never
// pushed). After the run the platform commits its `.joy` changes there and
// lands them on main via [`land_branch_yaml`].

pub fn jobwork_branch(job_id: &str) -> String {
    format!("joy/jobwork/{job_id}")
}

fn jobwork_worktree_name(job_id: &str) -> String {
    format!("jobwork-{job_id}")
}

/// Create the joywork worktree: fork `joy/jobwork/<job-id>` at HEAD (main's
/// tip) and check it out at `joywork_path`, replacing a stale registration or
/// branch of a crashed run.
pub fn create_joywork(
    repo_dir: &Path,
    job_id: &str,
    joywork_path: &Path,
) -> anyhow::Result<PathBuf> {
    let repo = open(repo_dir).map_err(err)?;
    let name = jobwork_worktree_name(job_id);
    if let Ok(wt) = repo.find_worktree(&name) {
        // the working tree is gone (caller checked); drop the registration
        if let Err(e) = wt.prune(Some(git2::WorktreePruneOptions::new().valid(true))) {
            tracing::warn!(worktree = %name, error = %e.message(),
                "stale joywork registration prune failed");
        }
    }
    let head = repo.head().map_err(err)?.peel_to_commit().map_err(err)?;
    let refname = format!("refs/heads/{}", jobwork_branch(job_id));
    repo.reference(&refname, head.id(), true, "joy-vcs: joywork fork")
        .map_err(err)?;
    let reference = repo.find_reference(&refname).map_err(err)?;
    let mut opts = git2::WorktreeAddOptions::new();
    opts.reference(Some(&reference));
    repo.worktree(&name, joywork_path, Some(&opts))
        .map_err(|e| anyhow::anyhow!("joywork add failed: {}", e.message()))?;
    Ok(joywork_path.to_path_buf())
}

/// Remove a job's joywork worktree and its local jobwork branch.
pub fn prune_joywork(repo_dir: &Path, job_id: &str, joywork_path: &Path) {
    prune_worktree(repo_dir, &jobwork_worktree_name(job_id), joywork_path);
    if let Ok(repo) = open(repo_dir) {
        if let Ok(mut b) = repo.find_branch(&jobwork_branch(job_id), git2::BranchType::Local) {
            if let Err(e) = b.delete() {
                tracing::warn!(job = %job_id, error = %e.message(),
                    "jobwork branch delete failed; a later round re-points it");
            }
        }
    }
}

/// Which branch every linked worktree of the clone has checked out: (worktree
/// name, branch). A worktree on a detached HEAD or one that cannot be opened is
/// left out.
pub fn worktree_branches(repo_dir: &Path) -> Vec<(String, String)> {
    let Ok(repo) = open(repo_dir) else {
        return Vec::new();
    };
    let Ok(names) = repo.worktrees() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for name in (0..names.len()).filter_map(|i| names.get(i).ok().flatten()) {
        let Ok(wt) = repo.find_worktree(name) else {
            continue;
        };
        let Ok(wt_repo) = git2::Repository::open_from_worktree(&wt) else {
            continue;
        };
        let Ok(head) = wt_repo.head() else {
            continue;
        };
        if !head.is_branch() {
            continue;
        }
        if let Ok(branch) = head.shorthand() {
            out.push((name.to_string(), branch.to_string()));
        }
    }
    out
}

/// The tip of `branch`: the local branch, else the remote-tracking ref.
fn any_branch_tip(repo: &git2::Repository, branch: &str) -> anyhow::Result<git2::Oid> {
    if let Ok(oid) = repo.refname_to_id(&format!("refs/heads/{branch}")) {
        return Ok(oid);
    }
    let remote = origin_or_first(repo)?;
    let name = remote
        .name()
        .map_err(err)?
        .ok_or_else(|| anyhow::anyhow!("remote name is not utf-8"))?;
    repo.refname_to_id(&format!("refs/remotes/{name}/{branch}"))
        .map_err(|_| anyhow::anyhow!("unknown branch: {branch}"))
}

/// A read-only view of `branch` in its own worktree: git keeps a branch in one
/// worktree and a job holds its branch, so the view has a detached head at the
/// branch's tip (no branch of its own, nothing to push). Calling again moves
/// the head to the current tip. A view standing on a mirror branch is detached
/// and the mirror dropped.
pub fn ensure_view_worktree(
    repo_dir: &Path,
    name: &str,
    branch: &str,
    path: &Path,
) -> anyhow::Result<()> {
    let repo = open(repo_dir).map_err(err)?;
    let tip = any_branch_tip(&repo, branch)?;
    if path.join(".git").exists() {
        let view = open(path).map_err(err)?;
        let head = view.head().ok();
        let on_branch = head
            .as_ref()
            .filter(|h| h.is_branch())
            .and_then(|h| h.shorthand().ok().map(str::to_string));
        if on_branch.is_none() && head.as_ref().and_then(|h| h.target()) == Some(tip) {
            return Ok(());
        }
        drop(head);
        // the platform's own view worktree: nothing of a person's is in it
        move_head_to(&view, "HEAD", tip, CheckoutMode::Force, "joy-vcs: view")?;
        if let Some(mirror) = on_branch {
            if let Ok(mut b) = repo.find_branch(&mirror, git2::BranchType::Local) {
                let _ = b.delete();
            }
        }
        return Ok(());
    }
    if let Ok(wt) = repo.find_worktree(name) {
        // the working tree is gone; drop the registration
        let _ = wt.prune(Some(git2::WorktreePruneOptions::new().valid(true)));
    }
    // libgit2 adds a worktree on a branch: a transient one, detached from
    // and deleted the moment the worktree stands
    let transient = format!("refs/heads/joy/view-add/{name}");
    repo.reference(&transient, tip, true, "joy-vcs: view (transient)")
        .map_err(err)?;
    let reference = repo.find_reference(&transient).map_err(err)?;
    let mut opts = git2::WorktreeAddOptions::new();
    opts.reference(Some(&reference));
    repo.worktree(name, path, Some(&opts))
        .map_err(|e| anyhow::anyhow!("view worktree add failed: {}", e.message()))?;
    let view = open(path).map_err(err)?;
    view.set_head_detached(tip).map_err(err)?;
    if let Ok(mut b) = repo.find_branch(&format!("joy/view-add/{name}"), git2::BranchType::Local) {
        b.delete().map_err(err)?;
    }
    Ok(())
}

pub fn branch_tip(repo_dir: &Path, branch: &str) -> anyhow::Result<String> {
    let repo = open(repo_dir).map_err(err)?;
    Ok(repo
        .refname_to_id(&format!("refs/heads/{branch}"))
        .map_err(err)?
        .to_string())
}

/// Validate a job branch's own commits (fork-point..HEAD of the worktree):
/// returns the first commit whose diff against its first parent touches a path
/// under `.joy/`, as `(commit-description, path)`; `None` means clean. Item
/// state never rides a job branch.
pub fn joy_commit_on_branch(
    checkout_dir: &Path,
    worktree_dir: &Path,
) -> anyhow::Result<Option<(String, String)>> {
    let main_repo = open(checkout_dir).map_err(err)?;
    let main_oid = main_repo
        .head()
        .map_err(err)?
        .target()
        .ok_or_else(|| anyhow::anyhow!("unborn HEAD in checkout"))?;
    // the linked worktree shares the checkout's object database, so main's
    // oid resolves here too
    let repo = open(worktree_dir).map_err(err)?;
    let tip = repo
        .head()
        .map_err(err)?
        .target()
        .ok_or_else(|| anyhow::anyhow!("unborn HEAD in worktree"))?;
    let fork = repo.merge_base(tip, main_oid).map_err(err)?;
    let mut walk = repo.revwalk().map_err(err)?;
    walk.push(tip).map_err(err)?;
    walk.hide(fork).map_err(err)?;
    for oid in walk {
        let oid = oid.map_err(err)?;
        let commit = repo.find_commit(oid).map_err(err)?;
        let tree = commit.tree().map_err(err)?;
        let parent_tree = match commit.parents().next() {
            Some(p) => Some(p.tree().map_err(err)?),
            None => None,
        };
        let diff = repo
            .diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), None)
            .map_err(err)?;
        for delta in diff.deltas() {
            for f in [delta.new_file().path(), delta.old_file().path()]
                .into_iter()
                .flatten()
            {
                if f.starts_with(".joy") {
                    let describe = format!(
                        "{:.8} ({})",
                        oid.to_string(),
                        commit.summary().ok().flatten().unwrap_or_default()
                    );
                    return Ok(Some((describe, f.display().to_string())));
                }
            }
        }
    }
    Ok(None)
}

/// The first path under `.joy/` in the diff of `branch` against its merge base
/// with HEAD (main). AcceptJob's second line of defense, which also catches
/// direct commits pushed to the branch on the forge.
pub fn branch_touches_joy(repo_dir: &Path, branch: &str) -> anyhow::Result<Option<String>> {
    let repo = open(repo_dir).map_err(err)?;
    let head = repo.head().map_err(err)?.peel_to_commit().map_err(err)?;
    let their = repo
        .find_branch(branch, git2::BranchType::Local)
        .map_err(|e| anyhow::anyhow!("branch {branch}: {}", e.message()))?
        .into_reference()
        .peel_to_commit()
        .map_err(err)?;
    let base_oid = repo
        .merge_base(head.id(), their.id())
        .unwrap_or_else(|_| head.id());
    let base_tree = repo
        .find_commit(base_oid)
        .map_err(err)?
        .tree()
        .map_err(err)?;
    let their_tree = their.tree().map_err(err)?;
    let diff = repo
        .diff_tree_to_tree(Some(&base_tree), Some(&their_tree), None)
        .map_err(err)?;
    for delta in diff.deltas() {
        for f in [delta.new_file().path(), delta.old_file().path()]
            .into_iter()
            .flatten()
        {
            if f.starts_with(".joy") {
                return Ok(Some(f.display().to_string()));
            }
        }
    }
    Ok(None)
}

/// Land a jobwork branch's `.joy` commit(s) onto the current branch (main):
/// fast-forward when main has not moved since the fork, else a three-way merge
/// with conflicting `.joy/*.yaml` resolved through joy-core's YAML engine (as
/// [`pull_merge`]). Does NOT push: the caller lands this in the same
/// gate-locked phase as the attempt write and pushes main once.
pub fn land_branch_yaml(
    repo_dir: &Path,
    branch: &str,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<String> {
    let span = tracing::info_span!("git.land_branch_yaml", repo = %repo_dir.display(), %branch);
    let _s = span.enter();
    let result = land_branch_yaml_inner(repo_dir, branch, message, author_name, author_email);
    if let Err(e) = &result {
        tracing::error!(repo = %repo_dir.display(), %branch, error = %e,
            "landing joywork changes on main failed");
    }
    result
}

fn land_branch_yaml_inner(
    repo_dir: &Path,
    branch: &str,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<String> {
    let repo = open(repo_dir).map_err(err)?;
    let head_refname = repo
        .head()
        .map_err(err)?
        .name()
        .map_err(|_| anyhow::anyhow!("unnamed HEAD"))?
        .to_string();
    let head = repo.head().map_err(err)?.peel_to_commit().map_err(err)?;
    let their = repo
        .find_branch(branch, git2::BranchType::Local)
        .map_err(|e| anyhow::anyhow!("branch {branch}: {}", e.message()))?
        .into_reference()
        .peel_to_commit()
        .map_err(err)?;
    let base = repo.merge_base(head.id(), their.id()).map_err(err)?;
    if their.id() == head.id() || base == their.id() {
        return Ok(head.id().to_string()); // nothing new on the branch
    }
    if base == head.id() {
        // main has not moved since the fork: fast-forward
        // the server's own checkout: joy owns it, so the tree is forced
        move_head_to(
            &repo,
            &head_refname,
            their.id(),
            CheckoutMode::Force,
            "joy-vcs: land joywork (ff)",
        )?;
        return Ok(their.id().to_string());
    }
    let mut index = repo.merge_commits(&head, &their, None).map_err(err)?;
    resolve_joy_conflicts(&repo, &mut index, &head, &their, ConflictPolicy::Owned)?;
    let tree_id = index.write_tree_to(&repo).map_err(err)?;
    let tree = repo.find_tree(tree_id).map_err(err)?;
    let sig = signature_now(repo_dir, author_name, author_email)?;
    let oid = repo
        .commit(None, &sig, &sig, message, &tree, &[&head, &their])
        .map_err(err)?;
    move_head_to(
        &repo,
        &head_refname,
        oid,
        CheckoutMode::Force,
        "joy-vcs: land joywork",
    )?;
    repo.cleanup_state().ok();
    Ok(oid.to_string())
}

/// Best-effort refresh of a local branch from the forge before AcceptJob's
/// checks: fetch `refs/heads/<branch>` and point the local ref at the remote
/// tip, so direct commits pushed to the branch become visible to the `.joy`
/// freeze and the merge. Errors (offline, unborn remote ref) leave the local
/// state.
pub fn refresh_branch_from_forge(repo_dir: &Path, branch: &str, auth: &Auth) {
    let refresh = || -> anyhow::Result<()> {
        let kind = auth.host_kind();
        let branch = branch.to_string();
        over_plan(
            repo_dir,
            auth,
            "fetch",
            super::contact::ContactDirection::Fetch,
            false,
            move |repo, remote, leg_auth, _leg| {
                let tracking = format!("refs/joy/branch-refresh/{branch}");
                let src = format!("refs/heads/{branch}");
                // download_over, like every fetch here: libgit2's
                // update_tips (and its unconditional FETCH_HEAD
                // truncation) never runs
                let Some(tip) = download_over(repo, remote, leg_auth, kind, &src, &tracking)?
                else {
                    anyhow::bail!("branch {branch} not on the forge");
                };
                repo.reference(
                    &format!("refs/heads/{branch}"),
                    tip,
                    true,
                    "joy-vcs: refresh job branch from forge",
                )
                .map_err(err)?;
                if let Ok(mut done) = repo.find_reference(&tracking) {
                    done.delete().ok();
                }
                Ok(())
            },
        )
    };
    if let Err(e) = refresh() {
        tracing::debug!(%branch, error = %e, "job branch refresh skipped; using local state");
    }
}

fn conflict_path(conflict: &git2::IndexConflict) -> Option<String> {
    let entry = conflict
        .our
        .as_ref()
        .or(conflict.their.as_ref())
        .or(conflict.ancestor.as_ref())?;
    Some(String::from_utf8_lossy(&entry.path).to_string())
}

fn index_entry(path: &str, blob: git2::Oid) -> git2::IndexEntry {
    git2::IndexEntry {
        ctime: git2::IndexTime::new(0, 0),
        mtime: git2::IndexTime::new(0, 0),
        dev: 0,
        ino: 0,
        mode: 0o100644,
        uid: 0,
        gid: 0,
        file_size: 0,
        id: blob,
        flags: 0,
        flags_extended: 0,
        path: path.as_bytes().to_vec(),
    }
}

/// The merged bytes for one conflicted Joy file, or `None` when this is
/// not a file Joy owns or its two sides really disagree.
fn resolve_joy_conflict(
    repo: &git2::Repository,
    conflict: &git2::IndexConflict,
    path: &str,
    head: &git2::Commit<'_>,
    their: &git2::Commit<'_>,
    rendered_exception: bool,
) -> Option<Vec<u8>> {
    let side = |entry: &Option<git2::IndexEntry>| -> Vec<u8> {
        entry
            .as_ref()
            .and_then(|e| repo.find_blob(e.id).ok())
            .map(|b| b.content().to_vec())
            .unwrap_or_default()
    };
    let base = side(&conflict.ancestor);
    let ours = side(&conflict.our);
    let theirs = side(&conflict.their);

    if crate::merge::is_joycrypt_blob(&ours) || crate::merge::is_joycrypt_blob(&theirs) {
        // opaque ciphertext: the newer side stands, the rule the driver
        // already follows for encrypted blobs
        return Some(if their.time().seconds() >= head.time().seconds() {
            theirs
        } else {
            ours
        });
    }
    if is_joy_log(path) {
        return Some(union_lines(&ours, &theirs));
    }
    // the event log: a writer file is the longer side or both sides' lines; a
    // flush file is immutable and named by its content, so two that collide are
    // the same file
    if crate::event_log::files::is_writer_path(path) {
        let text = |b: &[u8]| String::from_utf8_lossy(b).to_string();
        return Some(
            crate::event_log::files::merge_writer_file(&text(&ours), &text(&theirs)).into_bytes(),
        );
    }
    if crate::event_log::files::is_flush_path(path) {
        return (ours == theirs).then_some(ours);
    }
    if rendered_exception && is_joy_rendered_file(path) {
        return Some(if path == "SECURITY.md" {
            theirs
        } else {
            forge_side_keeping_own_lines(&ours, theirs)
        });
    }
    if !is_joy_yaml(path) {
        return None;
    }
    let text = |b: Vec<u8>| String::from_utf8(b).ok();
    let (base, ours, theirs) = (text(base)?, text(ours)?, text(theirs)?);
    // an item says no more when it changed: the newest event about it in each
    // side's log does
    let id = [&ours, &theirs].iter().find_map(|t| {
        let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(t).ok()?;
        v.get("id")?.as_str().map(String::from)
    });
    let newer = id.and_then(|id| {
        let newest = |c: &git2::Commit<'_>| {
            c.tree()
                .ok()
                .and_then(|t| crate::event_log::files::newest_event_in_tree(repo, &t, &id))
        };
        crate::merge::newer_side(newest(head).as_deref(), newest(their).as_deref())
    });
    crate::merge::merge_yaml_doc_with(&base, &ours, &theirs, newer)
        .ok()
        .map(|s| crate::items::merged_file_text(path, s).into_bytes())
}

/// Every Joy YAML file the merge resolves: any `.yaml` under `.joy/` (items,
/// job items, config, members, ...).
fn is_joy_yaml(path: &str) -> bool {
    path.starts_with(".joy/") && path.ends_with(".yaml")
}

/// Files outside `.joy` that joy renders itself (`SECURITY.md`,
/// `.gitattributes`, the managed block of `.gitignore`). Joy versions on
/// desktop and server render them differently, so a conflict is nobody's work:
/// the forge side stands and the reconcile renders them again.
fn is_joy_rendered_file(path: &str) -> bool {
    matches!(path, "SECURITY.md" | ".gitattributes" | ".gitignore")
}

/// The forge side of a file with joy's managed block next to a person's lines:
/// the forge's text plus the local lines outside joy's block it lacks, so a
/// person's own ignore entry survives.
fn forge_side_keeping_own_lines(ours: &[u8], theirs: Vec<u8>) -> Vec<u8> {
    let ours = String::from_utf8_lossy(ours).to_string();
    let mut out = String::from_utf8_lossy(&theirs).to_string();
    let mut in_block = false;
    for line in ours.lines() {
        if line.starts_with("### joy:start") {
            in_block = true;
        } else if line.starts_with("### joy:end") {
            in_block = false;
        } else if !in_block && !line.trim().is_empty() && !out.lines().any(|l| l == line) {
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    out.into_bytes()
}

fn is_joy_log(path: &str) -> bool {
    path.starts_with(".joy/logs/") && path.ends_with(".log")
}

/// Both sides' lines, each one once, in timestamp order. The log is
/// append-only and every line starts with its timestamp, so sorting is
/// the chronological order and the same on both sides of a merge.
fn union_lines(ours: &[u8], theirs: &[u8]) -> Vec<u8> {
    let ours = String::from_utf8_lossy(ours).to_string();
    let theirs = String::from_utf8_lossy(theirs).to_string();
    let mut all: Vec<&str> = ours.lines().chain(theirs.lines()).collect();
    all.sort_unstable();
    all.dedup();
    if all.is_empty() {
        return Vec::new();
    }
    let mut out = all.join("\n");
    out.push('\n');
    out.into_bytes()
}

/// AcceptJob's merge: refuse when the branch diff (merge base..branch) touches
/// `.joy/`, because job branches must not carry item state (`.joy` changes ride
/// main via the joywork landing); then merge the branch into main.
pub fn merge_job_branch(
    repo_dir: &Path,
    branch: &str,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<String> {
    let span = tracing::info_span!("git.merge_job_branch", repo = %repo_dir.display(), %branch);
    let _s = span.enter();
    let result = (|| -> anyhow::Result<String> {
        if let Some(path) = branch_touches_joy(repo_dir, branch)? {
            anyhow::bail!(
                "branch {branch} touches {path}: job branches must not carry item state; \
                 .joy changes belong on main"
            );
        }
        merge_branch(repo_dir, branch, message, author_name, author_email)
    })();
    if let Err(e) = &result {
        tracing::error!(repo = %repo_dir.display(), %branch, error = %e,
            "job branch merge refused or failed");
    }
    result
}

/// Merge `branch` into the current branch (main) with a merge commit and return
/// its id. Code (branch) and record changes (main) touch different files, so
/// the merge is clean; a real conflict is an error.
pub fn merge_branch(
    repo_dir: &std::path::Path,
    branch: &str,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<String> {
    let repo = open(repo_dir).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let their = repo
        .find_branch(branch, git2::BranchType::Local)
        .map_err(|e| anyhow::anyhow!("branch {branch}: {}", e.message()))?
        .into_reference()
        .peel_to_commit()
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let head = repo.head()?.peel_to_commit()?;
    let mut index = repo
        .merge_commits(&head, &their, None)
        .map_err(|e| anyhow::anyhow!("merge {branch}: {}", e.message()))?;
    if index.has_conflicts() {
        anyhow::bail!("merge of {branch} has conflicts");
    }
    let tree = repo.find_tree(index.write_tree_to(&repo)?)?;
    let sig = signature_now(repo_dir, author_name, author_email)?;
    let oid = repo.commit(None, &sig, &sig, message, &tree, &[&head, &their])?;
    // the server's own checkout (job branches are accepted there): forced
    move_head_to(
        &repo,
        &head_ref_name(&repo)?,
        oid,
        CheckoutMode::Force,
        "joy-vcs: merge job branch",
    )?;
    Ok(oid.to_string())
}

/// One changed file in a job branch vs its base.
pub struct DiffFile {
    pub path: String,
    pub patch: String,
    pub additions: u32,
    pub deletions: u32,
}

/// The diff of `branch` against its merge-base with HEAD (main): what the AI
/// proposes. Returns one entry per changed file with a unified patch.
pub fn branch_diff(repo_dir: &std::path::Path, branch: &str) -> anyhow::Result<Vec<DiffFile>> {
    let repo = open(repo_dir).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let head = repo.head()?.peel_to_commit()?;
    let their = repo
        .find_branch(branch, git2::BranchType::Local)
        .map_err(|e| anyhow::anyhow!("branch {branch}: {}", e.message()))?
        .into_reference()
        .peel_to_commit()?;
    let base_oid = repo
        .merge_base(head.id(), their.id())
        .unwrap_or_else(|_| head.id());
    let base_tree = repo.find_commit(base_oid)?.tree()?;
    let their_tree = their.tree()?;
    let mut opts = git2::DiffOptions::new();
    let diff = repo.diff_tree_to_tree(Some(&base_tree), Some(&their_tree), Some(&mut opts))?;

    let mut files: Vec<DiffFile> = Vec::new();
    let num_deltas = diff.deltas().len();
    for i in 0..num_deltas {
        if let Some(mut patch) = git2::Patch::from_diff(&diff, i)? {
            let delta = patch
                .delta()
                .new_file()
                .path()
                .or_else(|| patch.delta().old_file().path())
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let (_ctx, adds, dels) = patch.line_stats()?;
            let buf = patch.to_buf()?;
            files.push(DiffFile {
                path: delta,
                patch: String::from_utf8_lossy(&buf).to_string(),
                additions: adds as u32,
                deletions: dels as u32,
            });
        }
    }
    Ok(files)
}

/// Branch state of a checkout for the web header: current branch, all local
/// branches, ahead/behind vs the remote counterpart.
pub struct BranchState {
    pub branch: String,
    pub branches: Vec<String>,
    pub ahead: u32,
    pub behind: u32,
    pub has_remote: bool,
}

pub fn branch_state(repo_dir: &Path) -> anyhow::Result<BranchState> {
    let repo = open(repo_dir).map_err(err)?;
    // an unborn HEAD (fresh init, no commit yet) is a state, not an error
    let head = repo.head().ok();
    let branch = head
        .as_ref()
        .and_then(|h| h.shorthand().ok())
        .unwrap_or("HEAD")
        .to_string();
    let mut branches = Vec::new();
    for b in repo.branches(Some(git2::BranchType::Local)).map_err(err)? {
        let (b, _) = b.map_err(err)?;
        if let Some(name) = b.name().map_err(err)? {
            branches.push(name.to_string());
        }
    }
    branches.sort();
    let (mut ahead, mut behind, mut has_remote) = (0u32, 0u32, false);
    if let (Some(local), Ok(upstream)) = (
        head.as_ref().and_then(|h| h.target()),
        repo.find_branch(&branch, git2::BranchType::Local)
            .and_then(|b| b.upstream())
            .and_then(|u| {
                u.into_reference()
                    .target()
                    .ok_or_else(|| git2::Error::from_str("no upstream target"))
            }),
    ) {
        has_remote = true;
        if let Ok((a, b)) = repo.graph_ahead_behind(local, upstream) {
            ahead = a as u32;
            behind = b as u32;
        }
    }
    Ok(BranchState {
        branch,
        branches,
        ahead,
        behind,
        has_remote,
    })
}

/// Make sure `branch` exists as a local branch, created from the
/// remote-tracking ref when only the forge has it (a member's worktree starts
/// on the forge tip, not on somebody's HEAD). Errors when neither side knows
/// it. Never moves HEAD.
pub fn ensure_local_branch(repo_dir: &Path, branch: &str) -> anyhow::Result<()> {
    let repo = open(repo_dir).map_err(err)?;
    if repo.find_branch(branch, git2::BranchType::Local).is_ok() {
        return Ok(());
    }
    let remote_ref = repo
        .branches(Some(git2::BranchType::Remote))
        .map_err(err)?
        .flatten()
        .find(|(b, _)| {
            b.name()
                .ok()
                .flatten()
                .map(|full| full.split_once('/').map(|(_, s)| s).unwrap_or(full) == branch)
                .unwrap_or(false)
        })
        .ok_or_else(|| anyhow::anyhow!("unknown branch: {branch}"))?;
    let target = remote_ref.0.get().peel_to_commit().map_err(err)?;
    let mut local = repo.branch(branch, &target, false).map_err(err)?;
    // upstream set, so ahead/behind and the fast-forward know their ref
    if let Ok(Some(name)) = remote_ref.0.name() {
        local.set_upstream(Some(name)).map_err(err)?;
    }
    Ok(())
}

/// Bring every branch of the forge into the remote-tracking refs, as
/// [`fetch_branch`] does for the working branch. FETCH_HEAD is not touched.
/// Returns the advertised branch names.
pub fn fetch_heads(repo_dir: &Path, auth: &Auth) -> anyhow::Result<Vec<String>> {
    let span = tracing::info_span!("git.fetch-heads", repo = %repo_dir.display());
    let _s = span.enter();
    let kind = auth.host_kind();
    over_plan(
        repo_dir,
        auth,
        "fetch",
        super::contact::ContactDirection::Fetch,
        false,
        move |repo, remote, leg_auth, _leg| {
            // The tracking refs are named after the configured remote, read
            // before the contact: the contact may run over an anonymous remote
            // (renamed ssh host, or the https twin), which has no name.
            let remote_name = {
                let configured = origin_or_first(repo)?;
                configured
                    .name()
                    .map_err(err)?
                    .ok_or_else(|| anyhow::anyhow!("remote name is not utf-8"))?
                    .to_string()
            };
            let url = remote_url_of(remote);
            let proxy = proxy_for(&url, Some(repo))?;
            // one connection for the advertisement and the download, as
            // download_over does
            let mut connection = remote
                .connect_auth(
                    git2::Direction::Fetch,
                    Some(leg_auth.callbacks_as(kind, cred_source(Some(repo)))),
                    Some(proxy.options()),
                )
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?;
            let heads: Vec<(String, git2::Oid)> = connection
                .list()
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?
                .iter()
                .filter_map(|r| {
                    r.name()
                        .strip_prefix("refs/heads/")
                        .map(|b| (b.to_string(), r.oid()))
                })
                .collect();
            if heads.is_empty() {
                return Ok(Vec::new());
            }
            let refspecs: Vec<String> = heads
                .iter()
                .map(|(b, _)| format!("+refs/heads/{b}:refs/remotes/{remote_name}/{b}"))
                .collect();
            let refspec_strs: Vec<&str> = refspecs.iter().map(String::as_str).collect();
            let mut opts = git2::FetchOptions::new();
            opts.remote_callbacks(leg_auth.callbacks_as(kind, cred_source(Some(repo))));
            opts.proxy_options(proxy.options());
            connection
                .remote()
                .download(&refspec_strs, Some(&mut opts))
                .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?;
            drop(connection);
            // the tracking refs by hand, as download_over does:
            // update_tips would write FETCH_HEAD
            for (b, tip) in &heads {
                repo.reference(
                    &format!("refs/remotes/{remote_name}/{b}"),
                    *tip,
                    true,
                    "joy-vcs: fetch heads",
                )
                .map_err(err)?;
            }
            Ok(heads.into_iter().map(|(b, _)| b).collect())
        },
    )
}

/// The forge's default branch as the clone recorded it (`origin/HEAD`): `None`
/// when the clone carries no such pointer.
pub fn remote_head_branch(repo_dir: &Path) -> Option<String> {
    let repo = open(repo_dir).ok()?;
    let remote = origin_or_first(&repo).ok()?;
    let name = remote.name().ok()??.to_string();
    let head = repo
        .find_reference(&format!("refs/remotes/{name}/HEAD"))
        .ok()?;
    let target = head.symbolic_target().ok()??;
    target
        .strip_prefix(&format!("refs/remotes/{name}/"))
        .map(str::to_string)
}

/// Switch the checkout to `branch`, creating a local branch from the
/// remote-tracking ref when only the remote has it. Tree first, HEAD second:
/// the reverse leaves HEAD on the new branch with the old tree when checkout
/// fails or is partial, which reads as dirty and blocks every further switch.
pub fn checkout_branch(repo_dir: &Path, branch: &str) -> anyhow::Result<()> {
    let repo = open(repo_dir).map_err(err)?;
    let refname = format!("refs/heads/{branch}");
    if repo.find_reference(&refname).is_err() {
        let remote_ref = repo
            .branches(Some(git2::BranchType::Remote))
            .map_err(err)?
            .flatten()
            .find(|(b, _)| {
                b.name()
                    .ok()
                    .flatten()
                    .map(|full| full.split_once('/').map(|(_, s)| s).unwrap_or(full) == branch)
                    .unwrap_or(false)
            })
            .ok_or_else(|| anyhow::anyhow!("unknown branch: {branch}"))?;
        let target = remote_ref.0.get().peel_to_commit().map_err(err)?;
        repo.branch(branch, &target, false).map_err(err)?;
    }
    let target = repo
        .find_reference(&refname)
        .map_err(err)?
        .peel_to_commit()
        .map_err(err)?;
    repo.checkout_tree(
        target.as_object(),
        Some(git2::build::CheckoutBuilder::new().safe()),
    )
    .map_err(|e| anyhow::anyhow!("checkout: {}", e.message()))?;
    repo.set_head(&refname).map_err(err)?;
    Ok(())
}
#[cfg(test)]
mod init_on_git2_tests {
    use super::*;

    #[test]
    fn a_project_created_in_an_empty_repository_lands_on_the_named_branch() {
        let dir = tempfile::tempdir().unwrap();
        let repo_dir = dir.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        init_worktree(&repo_dir).unwrap();
        set_unborn_branch(&repo_dir, "trunk").unwrap();
        assert!(is_repository(&repo_dir));
        assert_eq!(head_branch(&repo_dir).as_deref(), Some("trunk"));
        std::fs::create_dir_all(repo_dir.join("inner")).unwrap();
        assert!(!is_repository(&repo_dir.join("inner")));
        std::fs::write(repo_dir.join("staged.md"), "in").unwrap();
        std::fs::write(repo_dir.join("unstaged.md"), "out").unwrap();
        stage_paths(&repo_dir, &["staged.md"]).unwrap();

        commit_index(&repo_dir, "set up", "Founder", "founder@example.com").unwrap();

        let repo = git2::Repository::open(&repo_dir).unwrap();
        assert_eq!(repo.head().unwrap().name().ok(), Some("refs/heads/trunk"));
        let tree = repo.head().unwrap().peel_to_tree().unwrap();
        assert!(tree.get_name("staged.md").is_some());
        assert!(
            tree.get_name("unstaged.md").is_none(),
            "only what was staged"
        );
        assert_eq!(tree_paths(&repo_dir, "HEAD"), vec!["staged.md".to_string()]);
        set_unborn_branch(&repo_dir, "other").unwrap();
        assert_eq!(repo.head().unwrap().name().ok(), Some("refs/heads/trunk"));
    }
}

#[cfg(test)]
mod clean_filter_tests {
    use super::*;

    /// libgit2 runs no external filter: a `filter=lfs` path committed through
    /// git2 carries the file's own bytes where git would have stored a pointer.
    #[test]
    fn libgit2_runs_no_clean_filter_so_the_content_would_be_the_blob() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = git2::Repository::init(root).unwrap();
        std::fs::write(root.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        std::fs::write(root.join("big.bin"), "the whole file, not a pointer").unwrap();

        // Staged the plain way, without the guard below.
        let mut index = repo.index().unwrap();
        index
            .add_all(["."], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let entry = index.get_path(Path::new("big.bin"), 0).unwrap();
        let blob = repo.find_blob(entry.id).unwrap();
        assert_eq!(
            std::str::from_utf8(blob.content()).unwrap(),
            "the whole file, not a pointer",
            "libgit2 stored the file itself, which is why the guard exists"
        );
        assert_eq!(
            external_filter(&repo, Path::new("big.bin")).as_deref(),
            Some("lfs")
        );
        assert_eq!(external_filter(&repo, Path::new(".gitattributes")), None);
    }

    #[test]
    fn the_sweeping_commit_path_refuses_a_filtered_path_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git2::Repository::init(root).unwrap();
        std::fs::write(root.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        std::fs::write(root.join("big.bin"), "content").unwrap();

        let failed = commit_everything(root, "seed [no-item]", "T", "t@example.com")
            .expect_err("a filtered path is refused");
        let text = failed.to_string();
        assert!(text.contains("big.bin"), "{text}");
        assert!(text.contains("filter=lfs"), "{text}");
        assert!(text.contains("runs none"), "{text}");
    }

    /// A deleted filtered path is not refused: there is no content for a filter
    /// to have rewritten.
    #[test]
    fn a_deleted_filtered_path_is_not_a_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = git2::Repository::init(root).unwrap();
        std::fs::write(root.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        // Tracked the way git would have left it: the pointer git's own clean
        // filter wrote, committed. Seeded through git2 directly, because joy's
        // own commit verbs are under test and refuse exactly this.
        std::fs::write(root.join("big.bin"), "version https://git-lfs/spec/v1\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new(".gitattributes")).unwrap();
        index.add_path(Path::new("big.bin")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let signature = git2::Signature::now("T", "t@example.com").unwrap();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            "seed [no-item]",
            &repo.find_tree(tree_id).unwrap(),
            &[],
        )
        .unwrap();

        std::fs::remove_file(root.join("big.bin")).unwrap();
        stage_all(root).expect("a deletion carries no content to rewrite");
        let oid = commit_index(root, "drop it [no-item]", "T", "t@example.com").unwrap();
        let tree = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap()
            .tree()
            .unwrap();
        assert!(
            tree.get_path(Path::new("big.bin")).is_err(),
            "the deletion is committed"
        );
    }

    /// `commit_all` leaves the filtered path out, says so in the log, and
    /// commits the rest.
    #[test]
    fn the_job_worktree_keeps_the_rest_of_the_work() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = git2::Repository::init(root).unwrap();
        std::fs::write(root.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        std::fs::write(root.join("big.bin"), "content, where a pointer belongs").unwrap();
        std::fs::write(root.join("src.rs"), "the work of the job").unwrap();

        let oid = commit_all(root, "work [no-item]", "T", "t@example.com")
            .expect("the job commit is written")
            .expect("something changed");
        let tree = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap()
            .tree()
            .unwrap();
        assert!(
            tree.get_path(Path::new("src.rs")).is_ok(),
            "the agent's work is in the commit"
        );
        assert!(
            tree.get_path(Path::new("big.bin")).is_err(),
            "the filtered path is not, because its blob would be the file"
        );
        assert!(root.join("big.bin").is_file());
    }

    /// The two verbs a person's checkout reaches: the desktop's release record
    /// is `add_all` plus `commit` (release_ops.rs:343). Both refuse the path
    /// instead of writing the file where the pointer belongs, and the index is
    /// left as it was.
    #[test]
    fn the_verbs_a_persons_checkout_reaches_refuse_a_filtered_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = git2::Repository::init(root).unwrap();
        std::fs::write(root.join(".gitattributes"), "*.psd filter=lfs -text\n").unwrap();
        std::fs::write(root.join("art.psd"), "pointer, please").unwrap();

        // the staging verb: this is where a file becomes a blob.
        let failed = stage_all(root).expect_err("a filtered path is refused");
        let text = failed.to_string();
        assert!(text.contains("art.psd"), "{text}");
        assert!(text.contains("filter=lfs"), "{text}");
        let index = repo.index().unwrap();
        assert!(
            index.get_path(Path::new("art.psd"), 0).is_none(),
            "nothing was written to the index"
        );

        // the commit verb, for an entry that got in some other way.
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("art.psd")).unwrap();
        index.write().unwrap();
        let failed = commit_index(root, "bump to v1.2.3 [no-item]", "T", "t@example.com")
            .expect_err("a commit of a filtered path is refused wherever the entry came from");
        let text = failed.to_string();
        assert!(text.contains("art.psd"), "{text}");
        assert!(repo.head().is_err(), "no commit was written: {text}");
    }

    #[test]
    fn the_same_verbs_commit_an_ordinary_checkout_as_before() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = git2::Repository::init(root).unwrap();
        std::fs::write(root.join("Cargo.toml"), "version = \"0.0.2\"\n").unwrap();

        stage_all(root).unwrap();
        let oid = commit_index(root, "bump to v0.0.2 [no-item]", "T", "t@example.com").unwrap();
        let commit = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap();
        assert!(commit
            .tree()
            .unwrap()
            .get_path(Path::new("Cargo.toml"))
            .is_ok());

        // Tracked and CHANGED: `update_all`'s half of `git add -A`, which the
        // guard covers too.
        std::fs::write(root.join("Cargo.toml"), "version = \"0.0.3\"\n").unwrap();
        stage_all(root).unwrap();
        assert!(commit_index(root, "bump to v0.0.3 [no-item]", "T", "t@example.com").is_ok());
    }

    /// The sentence `joy release record` prints when something of the person's
    /// was skipped must be true: only a tracked change outside joy's paths
    /// counts (`worktree_dirty` also counts untracked files and unreadable
    /// checkouts).
    #[test]
    fn only_a_tracked_change_outside_joys_paths_counts_as_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = git2::Repository::init(root).unwrap();
        std::fs::create_dir_all(root.join(".joy")).unwrap();
        std::fs::write(root.join(".joy/project.yaml"), "acronym: JOY\n").unwrap();
        std::fs::write(root.join("Cargo.toml"), "version = \"0.0.1\"\n").unwrap();
        commit_everything(root, "seed [no-item]", "T", "t@example.com").unwrap();
        let joys = vec![".joy".to_string(), "Cargo.toml".to_string()];

        // A build directory and an editor's scratch file: untracked, and
        // no answer to the question.
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::write(root.join("target/debug/joy"), "binary").unwrap();
        std::fs::write(root.join(".src.rs.swp"), "vim").unwrap();
        assert!(
            changes_outside(root, &joys).is_empty(),
            "untracked files are not the person's skipped work"
        );
        assert!(worktree_dirty(root), "...which is what the old test asked");

        // joy's own paths changed: also no answer, they are what joy
        // just committed.
        std::fs::write(root.join(".joy/project.yaml"), "acronym: JOY\nname: x\n").unwrap();
        std::fs::write(root.join("Cargo.toml"), "version = \"0.0.2\"\n").unwrap();
        assert!(changes_outside(root, &joys).is_empty());

        // A tracked file of the person's, changed: that IS an answer.
        std::fs::write(root.join("src.rs"), "half finished\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("src.rs")).unwrap();
        index.write().unwrap();
        assert_eq!(changes_outside(root, &joys), vec!["src.rs".to_string()]);
    }

    #[test]
    fn an_ordinary_checkout_commits_as_it_always_did() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = git2::Repository::init(root).unwrap();
        std::fs::write(root.join(".gitattributes"), "*.yaml merge=joy-yaml\n").unwrap();
        std::fs::write(root.join("a.txt"), "plain").unwrap();

        let oid = commit_everything(root, "seed [no-item]", "T", "t@example.com").unwrap();
        let commit = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap();
        assert!(commit.tree().unwrap().get_path(Path::new("a.txt")).is_ok());

        std::fs::write(root.join("b.txt"), "more").unwrap();
        assert!(commit_all(root, "work [no-item]", "T", "t@example.com")
            .unwrap()
            .is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The proxy decision travels in a cell and `contact_failed` puts it into
    /// the evidence: a 407 names the machine in the middle and never the forge.
    #[test]
    fn a_407_behind_a_proxy_names_the_proxy_and_the_cell_is_per_contact() {
        let libgit2 = || {
            git2::Error::new(
                git2::ErrorCode::Auth,
                git2::ErrorClass::Http,
                "proxy authentication required but no callback set",
            )
        };
        super::super::proxy::note(Some("proxy.acme.example:8080"), false);
        let failure = contact_failed(
            "https://github.com/joyint/joy.git",
            super::super::contact::ContactDirection::Fetch,
            libgit2(),
        );
        let text = format!("{failure}");
        assert!(
            text.contains("proxy.acme.example:8080"),
            "the proxy is named: {text}"
        );
        assert!(!text.contains("github.com"), "and the forge is not: {text}");

        // The cell belongs to one contact: the boundary forgets it
        // before the next one runs, and a contact that took no proxy
        // names none.
        super::super::proxy::forget();
        let failure = contact_failed(
            "https://github.com/joyint/joy.git",
            super::super::contact::ContactDirection::Fetch,
            libgit2(),
        );
        let text = format!("{failure}");
        assert!(
            !text.contains("proxy.acme.example"),
            "the last contact's proxy is not this one's: {text}"
        );
        assert!(
            text.contains("A proxy in front of github.com"),
            "and an unnamed proxy is said to be in front of the forge: {text}"
        );
    }

    /// The proxy password never appears in a log line or an error text. libgit2
    /// echoes the proxy URL joy built ("invalid URL: '%s'", http.c:340-342), so
    /// the detail line removes the credential from libgit2's words whenever the
    /// contact carried one.
    #[test]
    fn a_libgit2_message_that_carries_the_proxy_url_loses_the_password() {
        let libgit2 = || {
            git2::Error::new(
                git2::ErrorCode::GenericError,
                git2::ErrorClass::Http,
                "invalid URL: 'http://picard:tea-earl-grey-hot@proxy.acme.example:8080'",
            )
        };
        super::super::proxy::note(Some("proxy.acme.example:8080"), true);
        let evidence = super::super::contact::ContactEvidence::new(
            libgit2(),
            "https://github.com/joyint/joy.git",
            super::super::contact::ContactDirection::Fetch,
            super::super::contact::CredentialSource::TokenPresented,
        )
        .through_proxy("proxy.acme.example:8080".to_string());
        let verdict = super::super::contact::verdict(&evidence);
        assert!(
            !verdict.detail.contains("tea-earl-grey-hot"),
            "the password is out of the detail line: {}",
            verdict.detail
        );
        assert_eq!(
            verdict.detail,
            "libgit2: invalid URL: 'http://<credential>@proxy.acme.example:8080'"
        );

        // A contact whose proxy carried no credential keeps libgit2's
        // words exactly as they stand.
        super::super::proxy::note(Some("proxy.acme.example:8080"), false);
        let evidence = super::super::contact::ContactEvidence::new(
            git2::Error::new(
                git2::ErrorCode::GenericError,
                git2::ErrorClass::Net,
                "failed to resolve address for ssh://git@forge.acme.example",
            ),
            "https://github.com/joyint/joy.git",
            super::super::contact::ContactDirection::Fetch,
            super::super::contact::CredentialSource::TokenPresented,
        );
        assert!(
            super::super::contact::verdict(&evidence)
                .detail
                .contains("ssh://git@forge.acme.example"),
            "nothing is scrubbed off that path"
        );
        super::super::proxy::forget();
    }

    #[test]
    fn an_open_mode_signature_carries_the_member_as_the_address() {
        assert_eq!(
            member_signature(None, "scotty@example.com", Some("Scotty")).unwrap(),
            ("Scotty".to_string(), "scotty@example.com".to_string())
        );
        assert_eq!(
            member_signature(None, "scotty@example.com", None).unwrap(),
            (
                "scotty@example.com".to_string(),
                "scotty@example.com".to_string()
            )
        );
        // an empty or blank configured name is not a name (git2 refuses it)
        assert_eq!(
            member_signature(None, "scotty@example.com", Some("   ")).unwrap(),
            (
                "scotty@example.com".to_string(),
                "scotty@example.com".to_string()
            )
        );
    }

    #[test]
    fn an_anonymous_signature_is_the_opaque_id_in_both_fields() {
        let id = crate::member_id::opaque_member_id(&"ab".repeat(32)).unwrap();
        assert!(crate::member_id::is_opaque_member_id(&id));
        assert_eq!(
            member_signature(None, &id, Some("Scotty")).unwrap(),
            (id.clone(), id.clone())
        );
    }

    /// `signature_now` is the only way joy builds a signature: an empty display
    /// name cannot reach libgit2 as "failed to parse signature", and an
    /// anonymous member id cannot pick up a name on the way in.
    #[test]
    fn every_commit_passes_the_signature_gate() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        stage_paths(dir.path(), &["a.txt"]).unwrap();

        // A member with no configured name: the member stands in for it,
        // because git2 refuses the empty string.
        let oid = commit_index(dir.path(), "first", "", "scotty@example.com").unwrap();
        let commit = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap();
        assert_eq!(commit.author().name().ok(), Some("scotty@example.com"));
        assert_eq!(commit.author().email().ok(), Some("scotty@example.com"));

        let id = crate::member_id::opaque_member_id(&"cd".repeat(32)).unwrap();
        std::fs::write(dir.path().join("a.txt"), "b").unwrap();
        stage_paths(dir.path(), &["a.txt"]).unwrap();
        let oid = commit_index(dir.path(), "second", "Scotty", &id).unwrap();
        let commit = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap();
        assert_eq!(commit.author().name().ok(), Some(id.as_str()));
        assert_eq!(commit.author().email().ok(), Some(id.as_str()));

        let err = commit_index(dir.path(), "third", "Scotty", "  ").unwrap_err();
        assert!(err.to_string().starts_with("not signed in"), "{err}");
    }

    #[test]
    fn a_scoped_commit_leaves_the_persons_staged_work_alone() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        std::fs::create_dir_all(dir.path().join(".joy")).unwrap();
        std::fs::write(dir.path().join(".joy/project.yaml"), "name: first").unwrap();
        std::fs::write(dir.path().join("src.rs"), "half finished").unwrap();
        stage_paths(dir.path(), &[".joy", "src.rs"]).unwrap();

        let scope = vec![".joy".to_string()];
        let oid = commit_index_paths(dir.path(), &scope, "joy: first", "m", "m@e.c")
            .unwrap()
            .expect("joy's own path changed");
        let tree = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap()
            .tree()
            .unwrap();
        assert!(tree.get_path(Path::new(".joy/project.yaml")).is_ok());
        assert!(
            tree.get_path(Path::new("src.rs")).is_err(),
            "the person's staged file is not joy's to commit"
        );

        // Nothing of joy's changed since: the staged `src.rs` must not
        // make joy believe there is something to commit.
        assert!(
            commit_index_paths(dir.path(), &scope, "joy: again", "m", "m@e.c")
                .unwrap()
                .is_none()
        );

        std::fs::remove_file(dir.path().join(".joy/project.yaml")).unwrap();
        stage_paths(dir.path(), &[".joy"]).unwrap();
        let oid = commit_index_paths(dir.path(), &scope, "joy: gone", "m", "m@e.c")
            .unwrap()
            .expect("the deletion is a change");
        let tree = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap()
            .tree()
            .unwrap();
        assert!(tree.get_path(Path::new(".joy/project.yaml")).is_err());
        assert!(tree.get_path(Path::new("src.rs")).is_err());
    }

    #[test]
    fn two_pictures_name_what_was_written_between_them() {
        let dir = tempfile::tempdir().unwrap();
        git2::Repository::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("kept.txt"), "committed").unwrap();
        std::fs::write(dir.path().join("gone.txt"), "committed").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "ignored.txt\n").unwrap();
        stage_paths(dir.path(), &["kept.txt", "gone.txt", ".gitignore"]).unwrap();
        commit_index(dir.path(), "first", "m", "m@e.c").unwrap();

        std::fs::write(dir.path().join("kept.txt"), "the person's edit").unwrap();
        std::fs::write(dir.path().join("theirs.txt"), "untracked").unwrap();
        let before = checkout_picture(dir.path());
        assert_eq!(
            before.keys().collect::<Vec<_>>(),
            ["kept.txt", "theirs.txt"],
            "a clean path is not in the picture"
        );

        std::fs::write(dir.path().join("written.txt"), "new").unwrap();
        std::fs::remove_file(dir.path().join("gone.txt")).unwrap();
        std::fs::write(dir.path().join("ignored.txt"), "never seen").unwrap();
        stage_paths(dir.path(), &["theirs.txt"]).unwrap();
        let after = checkout_picture(dir.path());

        let changed: Vec<&String> = after
            .iter()
            .filter(|(path, holds)| before.get(*path) != Some(*holds))
            .map(|(path, _)| path)
            .collect();
        assert_eq!(changed, ["gone.txt", "written.txt"]);
        assert_eq!(after["gone.txt"], "gone");
    }

    /// The staged content of `path`, or `None` when the index holds no
    /// entry for it.
    fn staged_content(repo: &git2::Repository, path: &str) -> Option<String> {
        let mut index = repo.index().unwrap();
        index.read(true).unwrap();
        let entry = index.get_path(Path::new(path), 0)?;
        let blob = repo.find_blob(entry.id).unwrap();
        Some(String::from_utf8_lossy(blob.content()).into_owned())
    }

    #[test]
    fn staging_one_path_leaves_the_rest_of_the_tree_alone() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        std::fs::create_dir_all(dir.path().join(".joy/items")).unwrap();
        std::fs::write(dir.path().join("tracked.rs"), "as committed").unwrap();
        stage_paths(dir.path(), &["tracked.rs"]).unwrap();

        std::fs::write(dir.path().join("tracked.rs"), "edited, not staged").unwrap();
        std::fs::write(dir.path().join("new.rs"), "untracked").unwrap();
        std::fs::write(dir.path().join(".joy/items/a.yaml"), "id: a").unwrap();
        stage_paths(dir.path(), &[".joy/items/a.yaml"]).unwrap();

        assert_eq!(
            staged_content(&repo, ".joy/items/a.yaml").as_deref(),
            Some("id: a")
        );
        assert_eq!(
            staged_content(&repo, "tracked.rs").as_deref(),
            Some("as committed"),
            "a tracked file that changed elsewhere is not swept in"
        );
        assert_eq!(staged_content(&repo, "new.rs"), None);

        std::fs::write(dir.path().join(".joy/items/a.yaml"), "id: a\ntitle: b").unwrap();
        stage_paths(dir.path(), &[".joy/items/a.yaml"]).unwrap();
        assert_eq!(
            staged_content(&repo, ".joy/items/a.yaml").as_deref(),
            Some("id: a\ntitle: b")
        );
    }

    #[test]
    fn staging_a_path_that_is_gone_removes_it_from_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        std::fs::create_dir_all(dir.path().join(".joy/items")).unwrap();
        std::fs::write(dir.path().join(".joy/items/a.yaml"), "a").unwrap();
        std::fs::write(dir.path().join(".joy/items/b.yaml"), "b").unwrap();
        std::fs::write(dir.path().join("keep.rs"), "keep").unwrap();
        stage_paths(
            dir.path(),
            &[".joy/items/a.yaml", ".joy/items/b.yaml", "keep.rs"],
        )
        .unwrap();

        std::fs::remove_file(dir.path().join(".joy/items/a.yaml")).unwrap();
        stage_paths(dir.path(), &[".joy/items/a.yaml"]).unwrap();
        assert_eq!(staged_content(&repo, ".joy/items/a.yaml"), None);
        assert_eq!(
            staged_content(&repo, ".joy/items/b.yaml").as_deref(),
            Some("b")
        );

        std::fs::remove_dir_all(dir.path().join(".joy")).unwrap();
        stage_paths(dir.path(), &[".joy"]).unwrap();
        assert_eq!(staged_content(&repo, ".joy/items/b.yaml"), None);
        assert_eq!(staged_content(&repo, "keep.rs").as_deref(), Some("keep"));

        stage_paths(dir.path(), &["never/was/here.yaml"]).unwrap();
    }

    #[test]
    fn tracked_files_are_the_index_under_the_directory_without_joys_own() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git2::Repository::init(root).unwrap();
        std::fs::create_dir_all(root.join(".joy")).unwrap();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::create_dir_all(root.join("sub/docs")).unwrap();
        std::fs::write(root.join(".joy/project.yaml"), "acronym: JOY\n").unwrap();
        std::fs::write(root.join("VISION.md"), "v").unwrap();
        std::fs::write(root.join("docs/arch.md"), "a").unwrap();
        std::fs::write(root.join("sub/docs/own.md"), "o").unwrap();
        std::fs::write(root.join("scratch.md"), "untracked").unwrap();
        stage_paths(
            root,
            &[
                ".joy/project.yaml",
                "VISION.md",
                "docs/arch.md",
                "sub/docs/own.md",
            ],
        )
        .unwrap();

        assert_eq!(
            tracked_files(root),
            vec!["VISION.md", "docs/arch.md", "sub/docs/own.md"]
        );
        assert_eq!(tracked_files(&root.join("sub")), vec!["docs/own.md"]);
        let bare = tempfile::tempdir().unwrap();
        assert!(tracked_files(bare.path()).is_empty());
    }

    #[test]
    fn staging_honours_gitignore_for_untracked_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("tracked.log"), "first").unwrap();
        stage_paths(dir.path(), &["tracked.log"]).unwrap();
        std::fs::write(dir.path().join(".gitignore"), "*.log\n").unwrap();

        std::fs::write(dir.path().join("fresh.log"), "ignored").unwrap();
        std::fs::write(dir.path().join("tracked.log"), "second").unwrap();
        stage_paths(dir.path(), &["fresh.log", "tracked.log"]).unwrap();

        assert_eq!(staged_content(&repo, "fresh.log"), None);
        assert_eq!(
            staged_content(&repo, "tracked.log").as_deref(),
            Some("second")
        );
    }

    #[test]
    fn joys_own_writes_leave_ignored_paths_out_even_when_tracked() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        std::fs::create_dir_all(dir.path().join(".joy/items")).unwrap();
        std::fs::write(dir.path().join(".joy/local.yaml"), "first").unwrap();
        stage_paths(dir.path(), &[".joy/local.yaml"]).unwrap();
        std::fs::write(dir.path().join(".gitignore"), ".joy/local.yaml\n").unwrap();

        std::fs::write(dir.path().join(".joy/local.yaml"), "second").unwrap();
        std::fs::write(dir.path().join(".joy/items/a.yaml"), "a").unwrap();
        let staged =
            stage_unignored_paths(dir.path(), &[".joy/local.yaml", ".joy/items/a.yaml"]).unwrap();

        assert_eq!(staged, vec![".joy/items/a.yaml"]);
        assert_eq!(
            staged_content(&repo, ".joy/items/a.yaml").as_deref(),
            Some("a")
        );
        assert_eq!(
            staged_content(&repo, ".joy/local.yaml").as_deref(),
            Some("first"),
            "an ignored entry is not refreshed"
        );

        let staged = stage_unignored_paths(dir.path(), &[".joy/local.yaml"]).unwrap();
        assert!(staged.is_empty());

        std::fs::remove_file(dir.path().join(".joy/items/a.yaml")).unwrap();
        let staged = stage_unignored_paths(dir.path(), &[".joy/items/a.yaml"]).unwrap();
        assert_eq!(staged, vec![".joy/items/a.yaml"]);
        assert_eq!(staged_content(&repo, ".joy/items/a.yaml"), None);
    }

    #[test]
    fn local_config_values_are_read_together() {
        let dir = tempfile::tempdir().unwrap();
        assert!(local_config_values(dir.path(), &["joy.a"]).is_none());

        git2::Repository::init(dir.path()).unwrap();
        local_config_set(dir.path(), "joy.a", "one").unwrap();
        local_config_set(dir.path(), "joy.c", "three").unwrap();
        assert_eq!(
            local_config_values(dir.path(), &["joy.c", "joy.b", "joy.a"]),
            Some(vec![
                Some("three".to_string()),
                None,
                Some("one".to_string())
            ])
        );
    }

    #[test]
    fn staging_a_directory_takes_what_changed_beneath_it() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        std::fs::create_dir_all(dir.path().join(".joy/items")).unwrap();
        std::fs::write(dir.path().join(".joy/project.yaml"), "name: p").unwrap();
        std::fs::write(dir.path().join(".joy/items/a.yaml"), "a").unwrap();
        std::fs::write(dir.path().join("beside.rs"), "not joy's").unwrap();
        stage_paths(dir.path(), &[".joy"]).unwrap();

        assert_eq!(
            staged_content(&repo, ".joy/project.yaml").as_deref(),
            Some("name: p")
        );
        assert_eq!(
            staged_content(&repo, ".joy/items/a.yaml").as_deref(),
            Some("a")
        );
        assert_eq!(staged_content(&repo, "beside.rs"), None);
    }

    #[test]
    fn staging_from_a_subdirectory_resolves_the_path_from_there() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        let sub = dir.path().join("project");
        std::fs::create_dir_all(sub.join(".joy")).unwrap();
        std::fs::write(sub.join(".joy/project.yaml"), "name: p").unwrap();
        stage_paths(&sub, &[".joy/project.yaml"]).unwrap();
        assert_eq!(
            staged_content(&repo, "project/.joy/project.yaml").as_deref(),
            Some("name: p")
        );
    }

    #[test]
    fn a_signature_without_a_member_is_the_typed_error() {
        let err = member_signature(None, "   ", Some("Scotty")).unwrap_err();
        assert!(err.to_string().starts_with("not signed in"), "{err}");
        // the command line has no picker, so the sentence names its remedy
        assert!(err.to_string().contains("--user <address>"), "{err}");
        assert!(matches!(err, crate::error::JoyError::UnknownActingMember));
    }

    /// A server checkout never initialises submodules, and a fast-forward
    /// leaves their index entries at the clone's pointers. A .joy commit (or
    /// commit of named paths) takes every other path from HEAD, so a pointer is
    /// never turned back.
    #[test]
    fn a_scoped_commit_keeps_the_submodule_pointers_of_head() {
        let base = tempfile::tempdir().unwrap();
        let up = base.path().join("up");
        let forge = git2::Repository::init(&up).unwrap();
        let gitlink = |repo: &git2::Repository, oid: &str| {
            let mut index = repo.index().unwrap();
            index
                .add(&git2::IndexEntry {
                    ctime: git2::IndexTime::new(0, 0),
                    mtime: git2::IndexTime::new(0, 0),
                    dev: 0,
                    ino: 0,
                    mode: 0o160000,
                    uid: 0,
                    gid: 0,
                    file_size: 0,
                    id: git2::Oid::from_str(oid).unwrap(),
                    flags: 3,
                    flags_extended: 0,
                    path: b"sub".to_vec(),
                })
                .unwrap();
            index.write().unwrap();
        };
        let commit = |repo: &git2::Repository, message: &str| {
            let tree = repo
                .find_tree(repo.index().unwrap().write_tree().unwrap())
                .unwrap();
            let sig = git2::Signature::now("Tester", "tester@example.com").unwrap();
            let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
            let parents: Vec<&git2::Commit> = parent.iter().collect();
            repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &parents)
                .unwrap()
        };
        let pointer = |repo: &git2::Repository, rev: &str| {
            let commit = repo.find_commit(git2::Oid::from_str(rev).unwrap()).unwrap();
            commit
                .tree()
                .unwrap()
                .get_path(Path::new("sub"))
                .unwrap()
                .id()
                .to_string()
        };
        std::fs::create_dir_all(up.join(".joy")).unwrap();
        std::fs::write(up.join(".joy/item.yaml"), "id: X-1\n").unwrap();
        std::fs::write(up.join("VERSION"), "1.0.0\n").unwrap();
        let mut index = forge.index().unwrap();
        index.add_path(Path::new(".joy/item.yaml")).unwrap();
        index.add_path(Path::new("VERSION")).unwrap();
        index.write().unwrap();
        let old = "1111111111111111111111111111111111111111";
        let new = "2222222222222222222222222222222222222222";
        gitlink(&forge, old);
        commit(&forge, "seed");

        let checkout = base.path().join("checkout");
        clone_full(up.to_str().unwrap(), &Auth::token("irrelevant"), &checkout).expect("clone");
        gitlink(&forge, new);
        commit(&forge, "bump the submodule");
        let repo = git2::Repository::open(&checkout).unwrap();
        repo.find_remote("origin")
            .unwrap()
            .fetch(&["refs/heads/*:refs/remotes/origin/*"], None, None)
            .unwrap();
        ff_from_tracking(&checkout).expect("fast-forward");

        std::fs::write(checkout.join(".joy/item.yaml"), "id: X-2\n").unwrap();
        let joy = commit_joy(&checkout, "item [no-item]", "Tester", "tester@example.com")
            .unwrap()
            .expect("a .joy commit");
        assert_eq!(pointer(&repo, &joy), new);

        std::fs::write(checkout.join("VERSION"), "1.0.1\n").unwrap();
        let paths = commit_paths(
            &checkout,
            &["VERSION".to_string(), ".joy".to_string()],
            "bump to 1.0.1 [no-item]",
            "Tester",
            "tester@example.com",
        )
        .unwrap()
        .expect("a commit of named paths");
        assert_eq!(pointer(&repo, &paths), new);
        let file = |rev: &str, path: &str| {
            let commit = repo.find_commit(git2::Oid::from_str(rev).unwrap()).unwrap();
            let entry = commit.tree().unwrap().get_path(Path::new(path)).unwrap();
            let blob = repo.find_blob(entry.id()).unwrap();
            String::from_utf8(blob.content().to_vec()).unwrap()
        };
        assert_eq!(file(&joy, ".joy/item.yaml"), "id: X-2\n");
        assert_eq!(file(&paths, "VERSION"), "1.0.1\n");
    }

    #[test]
    fn clone_commit_push_pull_roundtrip() {
        let base = std::env::temp_dir().join(format!("jp-git-test-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let forge = base.join("forge.git");
        std::fs::create_dir_all(&forge).unwrap();
        git2::Repository::init_bare(&forge).unwrap();

        let seed = base.join("seed");
        let seed_repo = git2::Repository::init(&seed).unwrap();
        std::fs::create_dir_all(seed.join(".joy")).unwrap();
        std::fs::write(seed.join(".joy/marker"), "hello").unwrap();
        let mut index = seed_repo.index().unwrap();
        index
            .add_all(["."], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = seed_repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("Seed", "seed@example.com").unwrap();
        seed_repo
            .commit(Some("HEAD"), &sig, &sig, "seed", &tree, &[])
            .unwrap();
        seed_repo.remote("origin", forge.to_str().unwrap()).unwrap();
        let head = seed_repo.head().unwrap();
        let branch = head.shorthand().unwrap().to_string();
        seed_repo
            .find_remote("origin")
            .unwrap()
            .push(
                &[format!("refs/heads/{branch}:refs/heads/{branch}").as_str()],
                None,
            )
            .unwrap();

        // Clone like the server does (file URLs ignore the token callback).
        let checkout = base.join("checkout");
        clone_full(
            forge.to_str().unwrap(),
            &Auth::token("irrelevant"),
            &checkout,
        )
        .expect("clone");
        assert!(checkout.join(".joy/marker").exists());

        std::fs::write(checkout.join(".joy/item.yaml"), "id: X-1").unwrap();
        let committed =
            commit_joy(&checkout, "test: item", "Tester", "tester@example.com").expect("commit");
        assert!(committed.is_some());
        push(&checkout, &Auth::token("irrelevant")).expect("push");
        assert!(commit_joy(&checkout, "again", "T", "t@e.c")
            .unwrap()
            .is_none());

        let second = base.join("second");
        clone_full(forge.to_str().unwrap(), &Auth::token("irrelevant"), &second).expect("clone 2");
        assert!(second.join(".joy/item.yaml").exists());
        pull_ff(&checkout, &Auth::token("irrelevant")).expect("pull up-to-date");

        std::fs::remove_dir_all(&base).ok();
    }

    /// `.joy` changes never reach the branch commit: item state rides main, not
    /// job branches.
    #[test]
    fn worktree_branch_commit_push_roundtrip() {
        let base = std::env::temp_dir().join(format!("jp-wt-test-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let forge = base.join("forge.git");
        std::fs::create_dir_all(&forge).unwrap();
        git2::Repository::init_bare(&forge).unwrap();
        let seed = base.join("seed");
        let seed_repo = git2::Repository::init(&seed).unwrap();
        std::fs::write(seed.join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::create_dir_all(seed.join(".joy")).unwrap();
        std::fs::write(seed.join(".joy/marker.yaml"), "state: original\n").unwrap();
        let mut index = seed_repo.index().unwrap();
        index
            .add_all(["."], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = seed_repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("Seed", "seed@example.com").unwrap();
        seed_repo
            .commit(Some("HEAD"), &sig, &sig, "seed", &tree, &[])
            .unwrap();
        seed_repo.remote("origin", forge.to_str().unwrap()).unwrap();
        let branch0 = seed_repo.head().unwrap().shorthand().unwrap().to_string();
        seed_repo
            .find_remote("origin")
            .unwrap()
            .push(
                &[format!("refs/heads/{branch0}:refs/heads/{branch0}").as_str()],
                None,
            )
            .unwrap();

        let checkout = base.join("checkout");
        clone_full(forge.to_str().unwrap(), &Auth::token("x"), &checkout).expect("clone");

        let wt = base.join("wt");
        let job_branch = "joy/claude/X-1-abc";
        create_worktree(&checkout, "job-abc", job_branch, &wt).expect("worktree");
        assert!(wt.join("main.rs").exists());

        // the agent changes code AND (illegitimately) item state; the
        // fallback commit stages the code only
        std::fs::write(wt.join("main.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
        std::fs::write(wt.join("NEW.txt"), "added").unwrap();
        std::fs::write(wt.join(".joy/marker.yaml"), "state: tampered\n").unwrap();
        std::fs::write(wt.join(".joy/new-item.yaml"), "id: nope\n").unwrap();
        let committed = commit_all(&wt, "feat: work", "claude", "claude").expect("commit");
        assert!(committed.is_some());
        push_branch(&wt, &Auth::token("x")).expect("push");

        let forge_repo = git2::Repository::open_bare(&forge).unwrap();
        let branch_ref = forge_repo
            .find_reference(&format!("refs/heads/{job_branch}"))
            .expect("job branch on forge");
        let commit = branch_ref.peel_to_commit().unwrap();
        assert!(commit.message().unwrap().contains("feat: work"));
        let tree = commit.tree().unwrap();
        assert!(tree.get_name("NEW.txt").is_some());
        let joy = tree
            .get_name(".joy")
            .unwrap()
            .to_object(&forge_repo)
            .unwrap()
            .peel_to_tree()
            .unwrap();
        assert!(joy.get_name("new-item.yaml").is_none(), "no new .joy file");
        let marker = joy
            .get_name("marker.yaml")
            .unwrap()
            .to_object(&forge_repo)
            .unwrap()
            .peel_to_blob()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(marker.content()),
            "state: original\n",
            ".joy edit did not ride the fallback commit"
        );

        assert!(commit_all(&wt, "noise", "c", "c@e").unwrap().is_none());

        prune_worktree(&checkout, "job-abc", &wt);
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn merge_job_branch_refuses_item_state_on_the_branch() {
        let base = std::env::temp_dir().join(format!("jp-freeze-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let forge = base.join("forge.git");
        std::fs::create_dir_all(&forge).unwrap();
        git2::Repository::init_bare(&forge).unwrap();
        let seed = base.join("seed");
        let seed_repo = git2::Repository::init(&seed).unwrap();
        std::fs::write(seed.join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::create_dir_all(seed.join(".joy")).unwrap();
        std::fs::write(seed.join(".joy/item.yaml"), "id: X-1\n").unwrap();
        let mut index = seed_repo.index().unwrap();
        index
            .add_all(["."], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = seed_repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("Seed", "seed@example.com").unwrap();
        seed_repo
            .commit(Some("HEAD"), &sig, &sig, "seed", &tree, &[])
            .unwrap();
        seed_repo.remote("origin", forge.to_str().unwrap()).unwrap();
        let b = seed_repo.head().unwrap().shorthand().unwrap().to_string();
        seed_repo
            .find_remote("origin")
            .unwrap()
            .push(&[format!("refs/heads/{b}:refs/heads/{b}").as_str()], None)
            .unwrap();
        let checkout = base.join("checkout");
        clone_full(forge.to_str().unwrap(), &Auth::token("x"), &checkout).unwrap();

        let wt = base.join("wt-dirty");
        create_worktree(&checkout, "wt-dirty", "joy/claude/dirty", &wt).unwrap();
        std::fs::write(wt.join("ok.txt"), "fine\n").unwrap();
        std::fs::write(wt.join(".joy/item.yaml"), "id: X-1\nstatus: closed\n").unwrap();
        {
            let repo = open(&wt).unwrap();
            let mut idx = repo.index().unwrap();
            idx.add_all(["*"], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            idx.write().unwrap();
            let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
            let sig = git2::Signature::now("agent", "a@e.c").unwrap();
            let parent = repo.head().unwrap().peel_to_commit().unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "sneaky", &tree, &[&parent])
                .unwrap();
        }
        assert_eq!(
            branch_touches_joy(&checkout, "joy/claude/dirty").unwrap(),
            Some(".joy/item.yaml".to_string())
        );
        let err = merge_job_branch(&checkout, "joy/claude/dirty", "merge", "h", "h@e.c")
            .expect_err("dirty branch refused");
        assert!(
            err.to_string().contains("must not carry item state"),
            "clear refusal: {err}"
        );

        let wt2 = base.join("wt-clean");
        create_worktree(&checkout, "wt-clean", "joy/claude/clean", &wt2).unwrap();
        std::fs::write(wt2.join("ok.txt"), "fine\n").unwrap();
        commit_all(&wt2, "feat: clean", "c", "c@e.c").unwrap();
        assert_eq!(
            branch_touches_joy(&checkout, "joy/claude/clean").unwrap(),
            None
        );
        merge_job_branch(&checkout, "joy/claude/clean", "merge", "h", "h@e.c")
            .expect("clean branch merges");
        assert!(checkout.join("ok.txt").is_file());

        std::fs::remove_dir_all(&base).ok();
    }
}

#[cfg(test)]
mod engine_invariant_tests {
    use super::*;

    struct Rig {
        _tmp: tempfile::TempDir,
        forge: std::path::PathBuf,
        clone_dir: std::path::PathBuf,
        seed: std::path::PathBuf,
    }

    /// A bare "forge" with one commit on main, plus a clone the way the
    /// product clones. No network, real git2 semantics.
    fn rig() -> Rig {
        let tmp = tempfile::tempdir().expect("tempdir");
        let forge = tmp.path().join("forge.git");
        git2::Repository::init_bare(&forge).unwrap();
        let seed = tmp.path().join("seed");
        let seed_repo = git2::Repository::init(&seed).unwrap();
        std::fs::create_dir_all(seed.join(".joy")).unwrap();
        std::fs::write(seed.join(".joy/item.yaml"), "id: X-1\ntitle: one\n").unwrap();
        commit_everything(&seed_repo, "seed");
        seed_repo.remote("origin", forge.to_str().unwrap()).unwrap();
        push_current_branch(&seed_repo);
        let clone_dir = tmp.path().join("clone");
        clone_full(forge.to_str().unwrap(), &Auth::token(""), &clone_dir).expect("clone");
        Rig {
            _tmp: tmp,
            forge,
            clone_dir,
            seed,
        }
    }

    fn commit_everything(repo: &git2::Repository, message: &str) {
        let mut index = repo.index().unwrap();
        index
            .add_all(["."], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("Seed", "seed@example.com").unwrap();
        let parent = repo
            .head()
            .ok()
            .and_then(|h| h.target())
            .and_then(|o| repo.find_commit(o).ok());
        let parents: Vec<&git2::Commit> = parent.iter().collect();
        repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &parents)
            .unwrap();
    }

    fn push_current_branch(repo: &git2::Repository) {
        let branch = repo.head().unwrap().shorthand().unwrap().to_string();
        repo.find_remote("origin")
            .unwrap()
            .push(
                &[format!("refs/heads/{branch}:refs/heads/{branch}").as_str()],
                None,
            )
            .unwrap();
    }

    /// Neither `fetch_heads` nor `ensure_local_branch` writes FETCH_HEAD.
    #[test]
    fn a_forge_branch_the_clone_never_saw_becomes_a_local_branch_at_its_tip() {
        let rig = rig();
        let auth = Auth::token("");
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        let base = seed_repo.head().unwrap().peel_to_commit().unwrap();
        seed_repo.branch("feat", &base, false).unwrap();
        seed_repo.set_head("refs/heads/feat").unwrap();
        std::fs::write(rig.seed.join("feature.txt"), "on feat\n").unwrap();
        commit_everything(&seed_repo, "feat work");
        push_current_branch(&seed_repo);
        let feat_tip = seed_repo.head().unwrap().target().unwrap();

        assert!(
            ensure_local_branch(&rig.clone_dir, "feat").is_err(),
            "before the fetch the clone cannot know feat"
        );
        let fetch_head = rig.clone_dir.join(".git/FETCH_HEAD");
        std::fs::remove_file(&fetch_head).ok();
        let heads = fetch_heads(&rig.clone_dir, &auth).unwrap();
        assert!(heads.contains(&"feat".to_string()), "{heads:?}");
        assert!(!fetch_head.exists(), "fetch_heads wrote FETCH_HEAD");
        assert!(branch_names(&rig.clone_dir).contains(&"feat".to_string()));

        ensure_local_branch(&rig.clone_dir, "feat").unwrap();
        let clone = git2::Repository::open(&rig.clone_dir).unwrap();
        let local = clone.find_branch("feat", git2::BranchType::Local).unwrap();
        assert_eq!(
            local.get().target().unwrap(),
            feat_tip,
            "the forge's tip, not HEAD"
        );
        assert!(local.upstream().is_ok(), "the upstream is set");
        assert_ne!(
            clone.head().unwrap().shorthand().unwrap(),
            "feat",
            "HEAD stays where it was"
        );
        ensure_local_branch(&rig.clone_dir, "feat").unwrap();
    }

    #[test]
    fn the_choosable_branches_are_the_forges_not_the_clones_private_ones() {
        let rig = rig();
        let clone = git2::Repository::open(&rig.clone_dir).unwrap();
        let head = clone.head().unwrap().peel_to_commit().unwrap();
        clone.branch("joy/jobwork/X-1", &head, false).unwrap();
        let names = remote_branch_names(&rig.clone_dir);
        assert!(!names.iter().any(|n| n == "joy/jobwork/X-1"), "{names:?}");
        assert!(
            names.iter().any(|n| n == "main") || !names.is_empty(),
            "{names:?}"
        );
        assert!(!names.iter().any(|n| n == "HEAD"));
    }

    #[test]
    fn a_branch_held_by_a_worktree_is_readable_through_a_view_that_follows_it() {
        let rig = rig();
        let clone = git2::Repository::open(&rig.clone_dir).unwrap();
        let job_tree = rig.clone_dir.parent().unwrap().join("job-tree");
        create_worktree(&rig.clone_dir, "job-X-1", "joy/vibe/X-1", &job_tree).unwrap();
        let held = worktree_branches(&rig.clone_dir);
        assert!(
            held.contains(&("job-X-1".to_string(), "joy/vibe/X-1".to_string())),
            "{held:?}"
        );
        // a second worktree on the same branch is what git refuses
        let second = rig.clone_dir.parent().unwrap().join("second");
        assert!(create_worktree(&rig.clone_dir, "second", "joy/vibe/X-1", &second).is_err());

        let view = rig.clone_dir.parent().unwrap().join("view");
        ensure_view_worktree(&rig.clone_dir, "view-X-1", "joy/vibe/X-1", &view).unwrap();
        let tip = clone.refname_to_id("refs/heads/joy/vibe/X-1").unwrap();
        let view_repo = git2::Repository::open(&view).unwrap();
        assert_eq!(view_repo.head().unwrap().target(), Some(tip));
        assert!(
            view_repo.head_detached().unwrap(),
            "a view has no branch of its own"
        );
        let locals: Vec<String> = branch_names(&rig.clone_dir);
        assert!(
            !locals.iter().any(|b| b.starts_with("joy/view")),
            "no mirror left behind: {locals:?}"
        );
        assert!(
            !worktree_branches(&rig.clone_dir)
                .iter()
                .any(|(w, _)| w == "view-X-1"),
            "a detached view holds no branch"
        );

        let job_repo = git2::Repository::open(&job_tree).unwrap();
        std::fs::write(job_tree.join("work.txt"), "done\n").unwrap();
        commit_everything(&job_repo, "job work");
        let moved = clone.refname_to_id("refs/heads/joy/vibe/X-1").unwrap();
        assert_ne!(moved, tip);
        ensure_view_worktree(&rig.clone_dir, "view-X-1", "joy/vibe/X-1", &view).unwrap();
        let view_repo = git2::Repository::open(&view).unwrap();
        assert_eq!(view_repo.head().unwrap().target(), Some(moved));
        assert!(view_repo.head_detached().unwrap());
        assert!(view.join("work.txt").exists(), "the working tree followed");
        assert!(!rig.clone_dir.join(".git/FETCH_HEAD").exists());
    }

    #[test]
    fn a_worktree_added_from_a_linked_worktree_belongs_to_the_clone() {
        let rig = rig();
        let base = rig.clone_dir.parent().unwrap().join("feat");
        ensure_local_branch(&rig.clone_dir, "main").ok();
        let clone = git2::Repository::open(&rig.clone_dir).unwrap();
        let head = clone.head().unwrap().peel_to_commit().unwrap();
        clone.branch("feat", &head, false).unwrap();
        create_worktree(&rig.clone_dir, "branch-feat", "feat", &base).unwrap();
        std::fs::write(base.join("on-feat.txt"), "feat\n").unwrap();
        commit_everything(&git2::Repository::open(&base).unwrap(), "on feat");

        let job = rig.clone_dir.parent().unwrap().join("job");
        create_worktree(&base, "job-J-1", "joy/vibe/J-1", &job).unwrap();
        assert!(
            job.join("on-feat.txt").exists(),
            "forked from the branch's tip"
        );
        let held = worktree_branches(&rig.clone_dir);
        assert!(
            held.contains(&("job-J-1".to_string(), "joy/vibe/J-1".to_string())),
            "the clone lists it: {held:?}"
        );
        assert!(
            rig.clone_dir.join(".git/worktrees/job-J-1").is_dir(),
            "registered in the clone's common dir"
        );
        prune_worktree(&rig.clone_dir, "job-J-1", &job);
        assert!(!worktree_branches(&rig.clone_dir)
            .iter()
            .any(|(w, _)| w == "job-J-1"));
    }

    #[test]
    fn the_clone_knows_the_forges_default_branch() {
        let rig = rig();
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        let default = seed_repo.head().unwrap().shorthand().unwrap().to_string();
        assert_eq!(
            remote_head_branch(&rig.clone_dir).as_deref(),
            Some(default.as_str())
        );
    }

    #[test]
    fn no_verb_ever_writes_fetch_head() {
        let rig = rig();
        let auth = Auth::token("");
        let fetch_head = rig.clone_dir.join(".git/FETCH_HEAD");
        std::fs::remove_file(&fetch_head).ok();
        fetch_branch(&rig.clone_dir, &auth).unwrap();
        if fetch_head.exists() {
            panic!(
                "fetch_branch wrote FETCH_HEAD: {:?}",
                std::fs::read_to_string(&fetch_head)
            );
        }
        ff_from_tracking(&rig.clone_dir).unwrap();
        assert!(!fetch_head.exists(), "ff wrote FETCH_HEAD");
        assert!(!fetch_ref(
            &rig.clone_dir,
            &auth,
            "refs/joy/chats",
            "refs/joy/chats-tracking"
        )
        .unwrap());
        assert!(!fetch_head.exists(), "fetch_ref wrote FETCH_HEAD");
        pull_merge(&rig.clone_dir, &auth, "T", "t@example.com").unwrap();
        assert!(!fetch_head.exists(), "pull_merge wrote FETCH_HEAD");
        push(&rig.clone_dir, &auth).unwrap();
        assert!(!fetch_head.exists(), "push wrote FETCH_HEAD");
        let branch = open(&rig.clone_dir)
            .unwrap()
            .head()
            .unwrap()
            .shorthand()
            .unwrap()
            .to_string();
        refresh_branch_from_forge(&rig.clone_dir, &branch, &auth);
        assert!(
            !fetch_head.exists(),
            "refresh_branch_from_forge wrote FETCH_HEAD"
        );
    }

    #[test]
    fn one_advertisement_answers_for_several_refs() {
        let rig = rig();
        let auth = Auth::token("");
        let forge_repo = git2::Repository::open_bare(&rig.forge).unwrap();
        let tip = forge_repo.head().unwrap().target().unwrap();
        forge_repo
            .reference("refs/joy/chats", tip, true, "chats")
            .unwrap();
        let branch = open(&rig.clone_dir)
            .unwrap()
            .head()
            .unwrap()
            .shorthand()
            .unwrap()
            .to_string();
        let head_ref = format!("refs/heads/{branch}");

        let found = ls_remote_refs(
            &rig.clone_dir,
            &auth,
            &[head_ref.as_str(), "refs/joy/chats", "refs/joy/absent"],
        )
        .unwrap();
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[&head_ref], tip.to_string());
        assert_eq!(found["refs/joy/chats"], tip.to_string());
        assert!(!found.contains_key("refs/joy/absent"));

        assert_eq!(
            ls_remote_ref(&rig.clone_dir, &auth, "refs/joy/chats").unwrap(),
            Some(tip.to_string())
        );
        assert_eq!(
            ls_remote_ref(&rig.clone_dir, &auth, "refs/joy/absent").unwrap(),
            None
        );
    }

    #[test]
    fn a_forge_without_a_chats_ref_is_harmless() {
        let rig = rig();
        let auth = Auth::token("");
        let repo = git2::Repository::open(&rig.clone_dir).unwrap();
        let head = repo.head().unwrap().target().unwrap();
        repo.reference("refs/joy/chats-tracking", head, true, "stale")
            .unwrap();
        for _ in 0..2 {
            fetch_branch(&rig.clone_dir, &auth).unwrap();
            ff_from_tracking(&rig.clone_dir).unwrap();
            assert!(!fetch_ref(
                &rig.clone_dir,
                &auth,
                "refs/joy/chats",
                "refs/joy/chats-tracking"
            )
            .unwrap());
        }
        assert!(
            repo.find_reference("refs/joy/chats-tracking").is_err(),
            "the stale tracking ref must be gone"
        );
    }

    #[test]
    fn a_vanished_branch_is_named() {
        let rig = rig();
        let forge_repo = git2::Repository::open_bare(&rig.forge).unwrap();
        forge_repo
            .find_branch("main", git2::BranchType::Local)
            .or_else(|_| forge_repo.find_branch("master", git2::BranchType::Local))
            .unwrap()
            .rename("trunk", true)
            .unwrap();
        forge_repo.set_head("refs/heads/trunk").unwrap();
        let err = fetch_branch(&rig.clone_dir, &Auth::token("")).expect_err("branch is gone");
        let msg = err.to_string();
        assert!(msg.contains("not found on the forge"), "{msg}");
        assert!(!msg.contains("corrupted"), "{msg}");
    }

    #[test]
    fn diverged_histories_merge_yaml_aware_under_the_members_name() {
        let rig = rig();
        let auth = Auth::token("");
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        std::fs::create_dir_all(rig.seed.join(".joy/items")).unwrap();
        std::fs::write(
            rig.seed.join(".joy/items/X-1.yaml"),
            "id: X-1\ntitle: one\n",
        )
        .unwrap();
        commit_everything(&seed_repo, "item");
        push_current_branch(&seed_repo);
        fetch_branch(&rig.clone_dir, &auth).unwrap();
        ff_from_tracking(&rig.clone_dir).unwrap();
        std::fs::write(
            rig.seed.join(".joy/items/X-1.yaml"),
            "id: X-1\ntitle: forge\n",
        )
        .unwrap();
        commit_everything(&seed_repo, "remote change");
        push_current_branch(&seed_repo);
        std::fs::write(
            rig.clone_dir.join(".joy/items/X-1.yaml"),
            "id: X-1\ntitle: one\npriority: high\n",
        )
        .unwrap();
        let committed = commit_joy(
            &rig.clone_dir,
            "local change",
            "Member",
            "member@example.com",
        )
        .unwrap();
        assert!(committed.is_some());
        pull_merge(&rig.clone_dir, &auth, "Member", "member@example.com").unwrap();
        let merged = std::fs::read_to_string(rig.clone_dir.join(".joy/items/X-1.yaml")).unwrap();
        assert!(merged.contains("title: forge"), "{merged}");
        assert!(merged.contains("priority: high"), "{merged}");
        let repo = git2::Repository::open(&rig.clone_dir).unwrap();
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parents().len(), 2, "a real merge commit");
        assert_eq!(head.author().email().ok(), Some("member@example.com"));
        push(&rig.clone_dir, &auth).unwrap();
        let (ahead, behind) = ahead_behind(&rig.clone_dir).unwrap();
        assert_eq!((ahead, behind), (0, 0));
    }

    fn rig_with_two_files() -> Rig {
        let rig = rig();
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        std::fs::write(rig.seed.join("a.txt"), "a1").unwrap();
        std::fs::write(rig.seed.join("b.txt"), "b1").unwrap();
        commit_everything(&seed_repo, "two files");
        push_current_branch(&seed_repo);
        let auth = Auth::token("");
        fetch_branch(&rig.clone_dir, &auth).unwrap();
        ff_from_tracking(&rig.clone_dir).unwrap();
        rig
    }

    fn remote_changes(rig: &Rig, file: &str, text: &str) {
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        std::fs::write(rig.seed.join(file), text).unwrap();
        commit_everything(&seed_repo, "remote moves");
        push_current_branch(&seed_repo);
        fetch_branch(&rig.clone_dir, &Auth::token("")).unwrap();
    }

    #[test]
    fn a_fast_forward_keeps_a_local_change_it_does_not_touch() {
        let rig = rig_with_two_files();
        std::fs::write(rig.clone_dir.join("a.txt"), "my work").unwrap();
        remote_changes(&rig, "b.txt", "b2");
        ff_from_tracking(&rig.clone_dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("a.txt")).unwrap(),
            "my work"
        );
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("b.txt")).unwrap(),
            "b2"
        );
        assert_eq!(ahead_behind(&rig.clone_dir).unwrap(), (0, 0));
    }

    #[test]
    fn a_fast_forward_that_would_overwrite_local_work_names_the_path() {
        let rig = rig_with_two_files();
        std::fs::write(rig.clone_dir.join("a.txt"), "my work").unwrap();
        let before = head_commit(&rig.clone_dir);
        remote_changes(&rig, "a.txt", "a2");
        let error = ff_from_tracking(&rig.clone_dir).expect_err("local work is in the way");
        let typed = error
            .downcast_ref::<LocalChangesInTheWay>()
            .unwrap_or_else(|| panic!("not the typed error: {error}"));
        assert_eq!(typed.paths, vec!["a.txt".to_string()]);
        assert_eq!(head_commit(&rig.clone_dir), before);
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("a.txt")).unwrap(),
            "my work"
        );
        let error = merge_from_tracking(&rig.clone_dir, "t", "t@example.com")
            .expect_err("local work is in the way");
        assert!(error.downcast_ref::<LocalChangesInTheWay>().is_some());
    }

    /// A rig whose clone has a LOCAL COMMIT on `a.txt`, so the next merge
    /// is a real three-way merge, not a fast-forward.
    fn rig_diverged_on_a() -> Rig {
        let rig = rig_with_two_files();
        std::fs::write(rig.clone_dir.join("a.txt"), "a-local-commit").unwrap();
        super::commit_everything(&rig.clone_dir, "local", "t", "t@example.com").unwrap();
        rig
    }

    #[test]
    fn a_merge_keeps_a_local_change_it_does_not_touch() {
        let rig = rig_diverged_on_a();
        std::fs::write(rig.clone_dir.join("a.txt"), "a-uncommitted").unwrap();
        std::fs::write(rig.clone_dir.join("c.txt"), "untracked").unwrap();
        remote_changes(&rig, "b.txt", "b2");
        merge_from_tracking(&rig.clone_dir, "t", "t@example.com").unwrap();
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("a.txt")).unwrap(),
            "a-uncommitted"
        );
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("b.txt")).unwrap(),
            "b2"
        );
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("c.txt")).unwrap(),
            "untracked"
        );
    }

    #[test]
    fn a_merge_that_would_change_a_locally_modified_file_stops() {
        let rig = rig_diverged_on_a();
        std::fs::write(rig.clone_dir.join("b.txt"), "b-uncommitted").unwrap();
        remote_changes(&rig, "b.txt", "b2");
        let before = head_commit(&rig.clone_dir);
        let error = merge_from_tracking(&rig.clone_dir, "t", "t@example.com")
            .expect_err("local work is in the way");
        let typed = error
            .downcast_ref::<LocalChangesInTheWay>()
            .unwrap_or_else(|| panic!("not the typed error: {error}"));
        assert_eq!(typed.paths, vec!["b.txt".to_string()]);
        assert_eq!(head_commit(&rig.clone_dir), before);
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("b.txt")).unwrap(),
            "b-uncommitted"
        );
    }

    #[test]
    fn the_owned_fast_forward_overwrites_a_dirty_tracked_file() {
        let rig = rig_with_two_files();
        std::fs::write(rig.clone_dir.join("a.txt"), "dirt").unwrap();
        remote_changes(&rig, "a.txt", "a2");
        ff_from_tracking_owned(&rig.clone_dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("a.txt")).unwrap(),
            "a2"
        );
        assert_eq!(ahead_behind(&rig.clone_dir).unwrap(), (0, 0));
    }

    #[test]
    fn the_owned_merge_overwrites_a_dirty_tracked_file() {
        let rig = rig_diverged_on_a();
        std::fs::write(rig.clone_dir.join("b.txt"), "dirt").unwrap();
        remote_changes(&rig, "b.txt", "b2");
        merge_from_tracking_owned(&rig.clone_dir, "t", "t@example.com").unwrap();
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("b.txt")).unwrap(),
            "b2"
        );
    }

    /// Both sides changed `path`; the merge of a clone that committed
    /// `mine` locally against a forge that committed `theirs`.
    fn conflict_on(path: &str) -> (Rig, anyhow::Result<()>) {
        let rig = rig();
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        let dir = std::path::Path::new(path).parent().unwrap();
        std::fs::create_dir_all(rig.seed.join(dir)).unwrap();
        std::fs::write(rig.seed.join(path), "base: 1\n").unwrap();
        commit_everything(&seed_repo, "base");
        push_current_branch(&seed_repo);
        fetch_branch(&rig.clone_dir, &Auth::token("")).unwrap();
        ff_from_tracking(&rig.clone_dir).unwrap();
        std::fs::write(rig.clone_dir.join(path), "base: 1\nmine: 2\n").unwrap();
        super::commit_everything(&rig.clone_dir, "local", "t", "t@example.com").unwrap();
        remote_changes(&rig, path, "base: 1\ntheirs: 3\n");
        let result = merge_from_tracking(&rig.clone_dir, "t", "t@example.com");
        (rig, result)
    }

    #[test]
    fn a_conflict_in_a_joy_yaml_path_still_merges() {
        for path in [
            ".joy/members/a@b.yaml",
            ".joy/config/boards/main.yaml",
            ".joy/project.defaults.yaml",
            ".joy/project.yaml",
            ".joy/items/X-1.yaml",
            ".joy/jobs/X-JOB-1.yaml",
            ".joy/other.yaml",
        ] {
            let (rig, result) = conflict_on(path);
            result.unwrap_or_else(|e| panic!("{path}: {e}"));
            let merged = std::fs::read_to_string(rig.clone_dir.join(path)).unwrap();
            assert!(
                merged.contains("mine: 2") && merged.contains("theirs: 3"),
                "{path}: {merged}"
            );
        }
    }

    #[test]
    fn the_merge_rule_names_every_yaml_under_joy() {
        assert!(is_joy_yaml(".joy/members/a.yaml"));
        assert!(is_joy_yaml(".joy/config/boards/b.yaml"));
        assert!(is_joy_yaml(".joy/project.defaults.yaml"));
        assert!(is_joy_yaml(".joy/jobs/X-JOB-1.yaml"));
        assert!(is_joy_yaml(".joy/other.yaml"));
        assert!(!is_joy_yaml("README.yaml"));
    }

    #[test]
    fn a_conflict_in_security_md_takes_the_forge_side() {
        let (rig, result) = conflict_on("SECURITY.md");
        result.unwrap();
        assert_eq!(
            // a checkout on Windows may write CRLF line ends
            std::fs::read_to_string(rig.clone_dir.join("SECURITY.md"))
                .unwrap()
                .replace("\r\n", "\n"),
            "base: 1\ntheirs: 3\n"
        );
    }

    #[test]
    fn a_conflict_in_gitignore_keeps_the_persons_own_line() {
        let rig = rig();
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        std::fs::write(rig.seed.join(".gitignore"), "base\n").unwrap();
        commit_everything(&seed_repo, "base");
        push_current_branch(&seed_repo);
        fetch_branch(&rig.clone_dir, &Auth::token("")).unwrap();
        ff_from_tracking(&rig.clone_dir).unwrap();
        std::fs::write(rig.clone_dir.join(".gitignore"), "base\nmine-only\n").unwrap();
        super::commit_everything(&rig.clone_dir, "local", "t", "t@example.com").unwrap();
        remote_changes(&rig, ".gitignore", "base\nforge-line\n");
        merge_from_tracking(&rig.clone_dir, "t", "t@example.com").unwrap();
        let text = std::fs::read_to_string(rig.clone_dir.join(".gitignore")).unwrap();
        assert!(
            text.contains("forge-line") && text.contains("mine-only"),
            "{text}"
        );
    }

    #[test]
    fn a_conflict_outside_joy_ends_the_merge_and_changes_nothing() {
        let rig = rig();
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        std::fs::write(rig.seed.join("README.md"), "base\n").unwrap();
        commit_everything(&seed_repo, "readme");
        push_current_branch(&seed_repo);
        fetch_branch(&rig.clone_dir, &Auth::token("")).unwrap();
        ff_from_tracking(&rig.clone_dir).unwrap();
        std::fs::write(rig.clone_dir.join("README.md"), "mine\n").unwrap();
        super::commit_everything(&rig.clone_dir, "local readme", "t", "t@example.com").unwrap();
        remote_changes(&rig, "README.md", "theirs\n");
        let before = head_commit(&rig.clone_dir);
        let error = merge_from_tracking(&rig.clone_dir, "t", "t@example.com")
            .expect_err("a real disagreement");
        let typed = error
            .downcast_ref::<UnresolvedConflicts>()
            .unwrap_or_else(|| panic!("not the typed error: {error}"));
        assert_eq!(typed.paths, vec!["README.md".to_string()]);
        assert_eq!(head_commit(&rig.clone_dir), before);
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("README.md")).unwrap(),
            "mine\n"
        );
    }

    #[test]
    fn the_owned_merge_takes_the_forge_side_of_a_conflict_outside_joy() {
        let rig = rig();
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        std::fs::write(rig.seed.join("README.md"), "base\n").unwrap();
        commit_everything(&seed_repo, "readme");
        push_current_branch(&seed_repo);
        fetch_branch(&rig.clone_dir, &Auth::token("")).unwrap();
        ff_from_tracking(&rig.clone_dir).unwrap();
        std::fs::write(rig.clone_dir.join("README.md"), "mine\n").unwrap();
        super::commit_everything(&rig.clone_dir, "local readme", "t", "t@example.com").unwrap();
        remote_changes(&rig, "README.md", "theirs\n");
        merge_from_tracking_owned(&rig.clone_dir, "t", "t@example.com").unwrap();
        assert_eq!(
            // a checkout on Windows may write CRLF line ends
            std::fs::read_to_string(rig.clone_dir.join("README.md"))
                .unwrap()
                .replace("\r\n", "\n"),
            "theirs\n"
        );
    }

    fn head_commit(dir: &Path) -> git2::Oid {
        open(dir).unwrap().head().unwrap().target().unwrap()
    }

    #[test]
    fn a_remote_by_any_other_name_works() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let forge = tmp.path().join("forge.git");
        git2::Repository::init_bare(&forge).unwrap();
        let work = tmp.path().join("work");
        init_repo(&work, "main").unwrap();
        std::fs::write(work.join("a.txt"), "a").unwrap();
        super::commit_everything(&work, "seed", "t", "t@example.com").unwrap();
        add_remote(&work, "upstream", forge.to_str().unwrap()).unwrap();
        let auth = Auth::token("");
        push(&work, &auth).unwrap();
        fetch_branch(&work, &auth).unwrap();
        ff_from_tracking(&work).unwrap();
        let repo = open(&work).unwrap();
        assert!(
            repo.find_reference("refs/remotes/upstream/main").is_ok(),
            "the tracking ref lives under the remote's real name"
        );
        assert!(repo.find_reference("refs/remotes/origin/main").is_err());
        assert_eq!(ahead_behind(&work).unwrap(), (0, 0));
    }

    #[test]
    fn a_clean_clone_fast_forwards() {
        let rig = rig();
        let auth = Auth::token("");
        std::fs::write(rig.seed.join("code.txt"), "v2").unwrap();
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        commit_everything(&seed_repo, "remote moves");
        push_current_branch(&seed_repo);
        fetch_branch(&rig.clone_dir, &auth).unwrap();
        ff_from_tracking(&rig.clone_dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(rig.clone_dir.join("code.txt")).unwrap(),
            "v2"
        );
        let (ahead, behind) = ahead_behind(&rig.clone_dir).unwrap();
        assert_eq!((ahead, behind), (0, 0));
    }
}

#[cfg(test)]
mod pull_merge_tests {
    use super::*;

    fn commit_all(repo: &git2::Repository, message: &str) {
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let parents: Vec<git2::Commit> = repo
            .head()
            .ok()
            .and_then(|h| h.target())
            .and_then(|o| repo.find_commit(o).ok())
            .into_iter()
            .collect();
        let parent_refs: Vec<&git2::Commit> = parents.iter().collect();
        repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &parent_refs)
            .unwrap();
    }

    #[test]
    fn diverged_chat_writes_merge_and_push() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join("forge.git");
        git2::Repository::init_bare(&bare).unwrap();
        let url = bare.to_str().unwrap().to_string();

        let a_dir = tmp.path().join("a");
        let a = git2::Repository::clone(&url, &a_dir).unwrap();
        std::fs::create_dir_all(a_dir.join(".joy/chats")).unwrap();
        std::fs::write(
            a_dir.join(".joy/chats/c.yaml"),
            "id: c\ntitle: T\ncreated: 2026-07-05T10:00:00Z\nupdated: 2026-07-05T10:00:00Z\nparticipants:\n- a@x\nmessages:\n- id: m1\n  at: 2026-07-05T10:00:01Z\n  author: a@x\n  text: hello\n",
        )
        .unwrap();
        commit_all(&a, "seed");
        push(&a_dir, &Auth::token("")).unwrap();

        let b_dir = tmp.path().join("b");
        let _b = git2::Repository::clone(&url, &b_dir).unwrap();

        // A appends m2 and pushes; B appends m3 without knowing about m2
        std::fs::write(
            a_dir.join(".joy/chats/c.yaml"),
            "id: c\ntitle: T\ncreated: 2026-07-05T10:00:00Z\nupdated: 2026-07-05T10:00:02Z\nparticipants:\n- a@x\nmessages:\n- id: m1\n  at: 2026-07-05T10:00:01Z\n  author: a@x\n  text: hello\n- id: m2\n  at: 2026-07-05T10:00:02Z\n  author: a@x\n  text: from A\n",
        )
        .unwrap();
        commit_all(&a, "a: m2");
        push(&a_dir, &Auth::token("")).unwrap();

        let b = open(&b_dir).unwrap();
        std::fs::write(
            b_dir.join(".joy/chats/c.yaml"),
            "id: c\ntitle: T\ncreated: 2026-07-05T10:00:00Z\nupdated: 2026-07-05T10:00:03Z\nparticipants:\n- a@x\nmessages:\n- id: m1\n  at: 2026-07-05T10:00:01Z\n  author: a@x\n  text: hello\n- id: m3\n  at: 2026-07-05T10:00:03Z\n  author: b@x\n  text: from B\n",
        )
        .unwrap();
        commit_all(&b, "b: m3");

        assert!(push(&b_dir, &Auth::token("")).is_err());
        pull_merge(&b_dir, &Auth::token(""), "t", "t@example.com").unwrap();
        push(&b_dir, &Auth::token("")).unwrap();

        let merged = std::fs::read_to_string(b_dir.join(".joy/chats/c.yaml")).unwrap();
        assert!(merged.contains("from A"), "missing A's message: {merged}");
        assert!(merged.contains("from B"), "missing B's message: {merged}");
        let (ahead, behind) = ahead_behind(&b_dir).unwrap();
        assert_eq!((ahead, behind), (0, 0));
    }
}

#[cfg(test)]
mod credential_shape_tests {
    use super::*;

    /// git2 0.21 exposes no accessor for the user name and password of a
    /// plaintext credential (`Cred` holds one raw pointer), so the test reads
    /// libgit2's public struct `git_credential_userpass_plaintext`
    /// (include/git2/credential.h): the header, then the two strings. The
    /// credential is leaked.
    fn userpass(cred: git2::Cred) -> (String, String) {
        #[repr(C)]
        struct RawUserpass {
            credtype: u32,
            free: Option<extern "C" fn(*mut std::ffi::c_void)>,
            username: *const std::ffi::c_char,
            password: *const std::ffi::c_char,
        }
        assert_eq!(
            cred.credtype(),
            git2::Cred::userpass_plaintext("u", "p").unwrap().credtype(),
            "not a user-and-password credential"
        );
        unsafe {
            let raw = cred.unwrap().cast::<RawUserpass>();
            let user = std::ffi::CStr::from_ptr((*raw).username)
                .to_string_lossy()
                .into_owned();
            let password = std::ffi::CStr::from_ptr((*raw).password)
                .to_string_lossy()
                .into_owned();
            (user, password)
        }
    }

    fn is_userpass(cred: &git2::Cred) -> bool {
        cred.credtype() == git2::Cred::userpass_plaintext("u", "p").unwrap().credtype()
    }

    #[test]
    fn a_claimed_ghes_host_is_sent_x_access_token_on_the_first_attempt() {
        let url = "https://source.acme-internal.example/o/r.git";
        assert_eq!(known_forge_kind("source.acme-internal.example"), None);
        let mut credentials = Auth::token_for("ghp_token", ForgeKind::GitHubEnterprise)
            .credential_source(CredSource::none());
        let first = credentials(url, None, git2::CredentialType::USER_PASS_PLAINTEXT)
            .expect("a credential on the first attempt");
        assert_eq!(
            userpass(first),
            ("x-access-token".to_string(), "ghp_token".to_string())
        );
        // A claimed host never gets the other name on the second
        // attempt: the claim is not a guess to be corrected.
        let mut gitlab =
            Auth::token_for("glpat", ForgeKind::GitLab).credential_source(CredSource::none());
        let first = gitlab(url, None, git2::CredentialType::USER_PASS_PLAINTEXT).unwrap();
        assert_eq!(userpass(first), ("oauth2".to_string(), "glpat".to_string()));
        let second = gitlab(url, None, git2::CredentialType::USER_PASS_PLAINTEXT);
        assert!(
            second.is_err(),
            "a claimed host has one shape, not two, and then the chain"
        );
    }

    #[test]
    fn an_unclaimed_host_tries_the_second_shape_and_a_known_one_does_not() {
        let unknown = "https://forge.acme-internal.example/o/r.git";
        let mut credentials = Auth::token("tok").credential_source(CredSource::none());
        let first = credentials(unknown, None, git2::CredentialType::USER_PASS_PLAINTEXT).unwrap();
        assert_eq!(userpass(first), ("oauth2".to_string(), "tok".to_string()));
        let second = credentials(unknown, None, git2::CredentialType::USER_PASS_PLAINTEXT).unwrap();
        assert_eq!(
            userpass(second),
            ("x-access-token".to_string(), "tok".to_string()),
            "the empty-password shape is never one of the two"
        );
        let exhausted = match credentials(unknown, None, git2::CredentialType::USER_PASS_PLAINTEXT)
        {
            Ok(_) => panic!("nothing else to offer"),
            Err(e) => e,
        };
        assert!(
            exhausted.message().contains("refused the access token"),
            "{}",
            exhausted.message()
        );
        assert!(
            exhausted.message().contains("forge.acme-internal.example"),
            "{}",
            exhausted.message()
        );

        // github.com is in the table, so there is no second shape to
        // try: one attempt, then the chain.
        let known = "https://github.com/o/r.git";
        let mut credentials = Auth::token("tok").credential_source(CredSource::none());
        let first = credentials(known, None, git2::CredentialType::USER_PASS_PLAINTEXT).unwrap();
        assert_eq!(
            userpass(first),
            ("x-access-token".to_string(), "tok".to_string())
        );
        let exhausted = match credentials(known, None, git2::CredentialType::USER_PASS_PLAINTEXT) {
            Ok(_) => panic!("nothing else to offer"),
            Err(e) => e,
        };
        assert!(
            exhausted
                .message()
                .contains("refused the access token (sent as x-access-token)"),
            "{}",
            exhausted.message()
        );
    }

    /// Without honouring the `allowed` mask, an insteadOf rewrite to ssh makes
    /// libgit2 answer "authentication callback returned unsupported credentials
    /// type" (ssh_libssh2.c:415-418) and the person is told the token is wrong.
    #[test]
    fn a_mask_without_user_and_password_never_gets_the_token() {
        let mut credentials =
            Auth::token_for("ghp_token", ForgeKind::GitHub).credential_source(CredSource::none());
        // An https URL with an ssh-only mask: the chain holds a helper
        // step, which this mask cannot take, so the answer is the
        // sentence and never the token.
        let refused = match credentials(
            "https://github.com/o/r.git",
            None,
            git2::CredentialType::SSH_KEY,
        ) {
            Ok(_) => panic!("a token is not an ssh key"),
            Err(e) => e,
        };
        assert!(refused.message().contains("github.com"), "{refused}");
        assert!(
            !refused.message().contains("refused the access token"),
            "the token was never offered, so it was never refused: {refused}"
        );

        // The ssh URL an insteadOf rewrite produces: libgit2 asks for the user
        // name first, then a key. A user-and-password credential must never
        // come back, whatever the agent and key files hold.
        let ssh = "ssh://git@nothing.example.invalid/o/r.git";
        let user = credentials(ssh, None, git2::CredentialType::USERNAME)
            .expect("the one user name of this contact");
        assert_eq!(
            user.credtype(),
            git2::Cred::username("git").unwrap().credtype()
        );
        if let Ok(offered) = credentials(ssh, Some("git"), git2::CredentialType::SSH_KEY) {
            assert!(
                !is_userpass(&offered),
                "an ssh mask must never be answered with the token"
            );
        }
    }

    #[test]
    fn a_host_with_no_token_goes_straight_to_the_local_chain() {
        for auth in [
            Auth::Local,
            Auth::local(HostKind::Interactive),
            Auth::token(""),
        ] {
            let mut credentials = auth.credential_source(CredSource::none());
            let answer = credentials(
                "https://gitea.example.com/o/r.git",
                None,
                git2::CredentialType::USER_PASS_PLAINTEXT,
            );
            let error = answer.err().expect("no configuration, so no credential");
            assert!(
                error.message().contains("git configuration"),
                "{}",
                error.message()
            );
        }
    }

    /// Each forge wants its own name in front of the token; GitHub's convention
    /// sent to Codeberg makes a valid token look like an unsupported
    /// authentication method.
    #[test]
    fn every_forge_gets_the_name_it_expects() {
        assert_eq!(token_user("github.com", None), "x-access-token");
        assert_eq!(token_user("gitlab.com", None), "oauth2");
        assert_eq!(token_user("gitlab.self-hosted.example", None), "oauth2");
        // The Gitea family takes oauth2 as well, never
        // the token as the user name with an empty password.
        assert_eq!(token_user("codeberg.org", None), "oauth2");
        assert_eq!(token_user("gitea.int.joydev.com", None), "oauth2");
    }

    #[test]
    fn the_engine_table_holds_three_hosts_and_guesses_at_none() {
        assert_eq!(known_forge_kind("github.com"), Some(ForgeKind::GitHub));
        assert_eq!(known_forge_kind("ssh.github.com"), Some(ForgeKind::GitHub));
        assert_eq!(known_forge_kind("gitlab.com"), Some(ForgeKind::GitLab));
        assert_eq!(
            known_forge_kind("altssh.gitlab.com"),
            Some(ForgeKind::GitLab)
        );
        assert_eq!(known_forge_kind("codeberg.org"), Some(ForgeKind::Gitea));
        for guessable in [
            "github.internal.example",
            "gitlab.acme.example",
            "gitea.int.joydev.com",
            "forgejo.example.org",
            "source.acme-internal.example",
        ] {
            assert_eq!(known_forge_kind(guessable), None, "for {guessable}");
        }
        // A Gitea behind a name that says GitHub gets both shapes, one
        // per attempt, and the second one is the one it accepts.
        let url = "https://github.internal.example/o/r.git";
        let mut credentials = Auth::token("tok").credential_source(CredSource::none());
        let first = credentials(url, None, git2::CredentialType::USER_PASS_PLAINTEXT).unwrap();
        assert_eq!(userpass(first), ("oauth2".to_string(), "tok".to_string()));
        let second = credentials(url, None, git2::CredentialType::USER_PASS_PLAINTEXT).unwrap();
        assert_eq!(
            userpass(second),
            ("x-access-token".to_string(), "tok".to_string())
        );
    }

    #[test]
    fn a_claimed_host_decides_the_shape_whatever_its_name_says() {
        // A GitHub Enterprise Server host with nothing in its name:
        // only the plugin's claim gets the shape right on the first
        // attempt.
        let host = "source.acme-internal.example";
        assert_eq!(known_forge_kind(host), None);
        assert_eq!(
            token_user(host, Some(ForgeKind::GitHubEnterprise)),
            "x-access-token"
        );
        assert_eq!(token_user(host, Some(ForgeKind::Gitea)), "oauth2");
        // And the claim wins over a name that points elsewhere.
        assert_eq!(
            token_user("gitlab.acme.example", Some(ForgeKind::GitHubEnterprise)),
            "x-access-token"
        );
    }

    #[test]
    fn the_empty_password_shape_is_never_sent() {
        for host in [
            "github.com",
            "gitlab.com",
            "codeberg.org",
            "gitea.example.com",
            "anything.else.example",
            "",
        ] {
            assert!(!token_user(host, None).is_empty(), "for {host}");
            assert!(!other_token_user(host).is_empty(), "for {host}");
            assert_ne!(token_user(host, None), other_token_user(host));
        }
    }

    #[test]
    fn the_plugin_ids_map_onto_the_families() {
        assert_eq!(ForgeKind::from_plugin_id("github"), Some(ForgeKind::GitHub));
        assert_eq!(ForgeKind::from_plugin_id("GitLab"), Some(ForgeKind::GitLab));
        assert_eq!(ForgeKind::from_plugin_id("forgejo"), Some(ForgeKind::Gitea));
        assert_eq!(ForgeKind::from_plugin_id("sourcehut"), None);
    }

    #[test]
    fn a_host_that_never_named_its_kind_is_the_quiet_one() {
        assert_eq!(Auth::Local.host_kind(), HostKind::Background);
        assert!(!Auth::Local.host_kind().may_prompt());
        assert_eq!(
            Auth::local(HostKind::Interactive).host_kind(),
            HostKind::Interactive
        );
        assert!(Auth::local(HostKind::Interactive).host_kind().may_prompt());
        assert_eq!(Auth::token("t").host_kind(), HostKind::Background);
        assert_eq!(
            Auth::token_for("t", ForgeKind::GitLab).claimed_kind(),
            Some(ForgeKind::GitLab)
        );
        assert_eq!(Auth::token("t").claimed_kind(), None);
    }

    /// A remote the ssh config does not rename is handed to libgit2 as
    /// configured. The rewrite is pinned in
    /// tests/components/ssh_config_alias.rs, which owns HOME.
    ///
    /// git honours `remote.<name>.pushurl` for a push, libgit2 only half: it
    /// picks the transport from the push url and the local transport pushes to
    /// `remote->url` (transports/local.c:396-397), so "fetch from the forge,
    /// push to a local path" fails with "failed to resolve path <the https
    /// url>". joy dials the push url itself.
    #[test]
    fn a_push_goes_to_the_push_url_and_a_fetch_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        repo.remote("origin", "https://github.com/joyint/joy.git")
            .unwrap();
        repo.config()
            .unwrap()
            .set_str("remote.origin.pushurl", "/srv/mirrors/joy.git")
            .unwrap();

        let push = contact_remote(&repo, super::super::contact::ContactDirection::Push).unwrap();
        assert_eq!(push.url().ok(), Some("/srv/mirrors/joy.git"));
        drop(push);

        let fetch = contact_remote(&repo, super::super::contact::ContactDirection::Fetch).unwrap();
        assert_eq!(fetch.url().ok(), Some("https://github.com/joyint/joy.git"));
        assert_eq!(
            fetch.name().ok().flatten(),
            Some("origin"),
            "a fetch keeps the named remote and its refspecs"
        );
    }

    #[test]
    fn a_remote_without_a_push_url_is_the_named_one_either_way() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        repo.remote("origin", "https://codeberg.org/joyint/joy.git")
            .unwrap();
        for direction in [
            super::super::contact::ContactDirection::Push,
            super::super::contact::ContactDirection::Fetch,
        ] {
            let remote = contact_remote(&repo, direction).unwrap();
            assert_eq!(remote.name().ok().flatten(), Some("origin"));
            assert_eq!(
                remote.url().ok(),
                Some("https://codeberg.org/joyint/joy.git")
            );
        }
    }

    #[test]
    fn a_remote_no_ssh_config_renames_is_contacted_as_it_stands() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        repo.remote("origin", "https://github.com/joyint/joy.git")
            .unwrap();
        let remote = contact_remote(&repo, super::super::contact::ContactDirection::Fetch)
            .expect("the configured remote");
        assert_eq!(remote.url().ok(), Some("https://github.com/joyint/joy.git"));
        assert_eq!(
            remote.name().ok().flatten(),
            Some("origin"),
            "the named remote, so its refspecs and its tracking refs stand"
        );
    }

    /// git applies an `insteadOf` rule before ssh reads its config, and so does
    /// libgit2 (remote.c:254-255, :509-510). Where there is such a rule, joy's
    /// own `HostName` rewrite stands back, so the rule's target is what is
    /// dialled.
    #[test]
    fn an_insteadof_rule_keeps_joys_own_rewrite_out_of_the_way() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        {
            let mut config = repo.config().unwrap();
            config
                .set_str("url.git@github.com:.insteadOf", "work:")
                .unwrap();
            config
                .set_str("url.git@codeberg.org:.pushInsteadOf", "cb:")
                .unwrap();
        }
        assert!(rewritten_by_insteadof(&repo, "work:joyint/joy.git"));
        assert!(rewritten_by_insteadof(&repo, "cb:joyint/joy.git"));
        assert!(!rewritten_by_insteadof(&repo, "git@work:joyint/joy.git"));
        assert!(!rewritten_by_insteadof(
            &repo,
            "https://github.com/joyint/joy.git"
        ));
    }

    #[test]
    fn an_https_remote_offers_the_helper_and_says_so_when_it_has_none() {
        let mut state = ChainState::prepare(
            "https://gitea.example.com/o/r.git",
            None,
            HostKind::Background,
            None,
        );
        assert_eq!(state.host, "gitea.example.com");
        assert_eq!(state.steps.len(), 1);
        let mut chain = LocalChain::new(HostKind::Background);
        let error = match chain.credential(
            "https://gitea.example.com/o/r.git",
            None,
            git2::CredentialType::USER_PASS_PLAINTEXT,
            &CredSource::none(),
        ) {
            Ok(_) => panic!("a chain with no configuration cannot answer"),
            Err(e) => e,
        };
        assert!(
            error.message().contains("gitea.example.com"),
            "{}",
            error.message()
        );
        assert!(
            error.message().contains("git configuration"),
            "{}",
            error.message()
        );
        let _ = state.take_next(git2::CredentialType::USER_PASS_PLAINTEXT);
    }

    #[test]
    fn an_exhausted_chain_is_needs_sign_in_and_not_an_error() {
        for url in ["https://github.com/o/r.git", "ssh://git@github.com/o/r.git"] {
            let mut chain = LocalChain::new(HostKind::Background);
            let mut error = None;
            // The https chain offers the helper and the ssh chain its own
            // candidates; both end with nothing. DEFAULT is answered once with
            // "I have nothing" before the chain gives up, as libgit2 re-enters
            // the callback.
            for _ in 0..8 {
                match chain.credential(
                    url,
                    None,
                    git2::CredentialType::USER_PASS_PLAINTEXT
                        | git2::CredentialType::SSH_KEY
                        | git2::CredentialType::DEFAULT,
                    &CredSource::none(),
                ) {
                    Ok(_) => continue,
                    Err(e) => {
                        error = Some(e);
                        break;
                    }
                }
            }
            let error = error.expect("a chain with nothing in it gives up");
            assert_eq!(error.code(), git2::ErrorCode::Auth, "for {url}");
            let evidence = super::super::contact::ContactEvidence::new(
                error,
                url,
                super::super::contact::ContactDirection::Fetch,
                super::super::contact::CredentialSource::NonePresented,
            );
            assert_eq!(
                super::super::contact::classify(&evidence),
                super::super::contact::Failure::NeedsSignIn,
                "for {url}"
            );
        }
    }

    /// On Windows the agent is offered even when joy's own probe found none, so
    /// the refusal note must not claim it held identities.
    #[test]
    fn an_agent_offered_blind_is_not_reported_as_having_refused() {
        let blind = super::super::ssh_auth::chain_for(
            "github.com",
            None,
            &super::super::ssh_config::HostSettings::default(),
            HostKind::Background,
            &super::super::ssh_auth::Agent::Missing,
            true,
        );
        assert!(blind.agent_blind, "the Windows carve out offers the agent");
        let mut state = ChainState::prepare(
            "ssh://git@github.com/o/r.git",
            None,
            HostKind::Background,
            None,
        );
        state.blind_agent = true;
        state.presented = Some(Presented::Agent);
        state.note_refusal("ssh://git@github.com/o/r.git");
        assert_eq!(
            state.notes.last().unwrap(),
            "no ssh agent answered for github.com"
        );
        state.blind_agent = false;
        state.presented = Some(Presented::Agent);
        state.note_refusal("ssh://git@github.com/o/r.git");
        assert_eq!(
            state.notes.last().unwrap(),
            "the ssh agent's identities were refused by github.com"
        );
    }

    #[test]
    fn the_user_name_stays_the_same_however_often_it_is_asked() {
        let mut state = ChainState::prepare(
            "ssh://deploy@git.example.invalid/o/r.git",
            None,
            HostKind::Background,
            None,
        );
        let first = state.user.clone();
        assert_eq!(first, "deploy");
        for _ in 0..3 {
            assert!(state.user_name().is_ok());
            assert_eq!(state.user, first);
        }
        assert!(state.user_name().is_err());
    }

    #[test]
    fn a_candidate_the_forge_does_not_accept_is_skipped_not_offered() {
        let mut state = ChainState::prepare(
            "https://gitea.example.com/o/r.git",
            None,
            HostKind::Background,
            None,
        );
        // An https chain holds a helper step, which an ssh-only mask
        // cannot take: it is skipped, and the chain is then empty.
        assert!(state.take_next(git2::CredentialType::SSH_KEY).is_none());
        assert!(state.exhausted().contains("gitea.example.com"));
    }

    #[test]
    fn a_remote_with_nothing_in_the_way_is_not_guarded_against() {
        assert!(guard_transport(None).is_ok());
        assert!(guard_transport(Some("https://github.com/o/r.git")).is_ok());
        assert!(guard_transport(Some("/srv/git/local.git")).is_ok());
    }

    /// The host is a name no ssh config can hold an opinion about, so the
    /// answer is the guard's and not the machine's.
    #[test]
    fn a_broken_known_hosts_file_stops_an_ssh_contact_with_the_line_number() {
        let sentence = || Some("/home/troi/.ssh/known_hosts line 7: ... ".to_string());
        let ssh = "git@known-hosts.invalid:owner/repo.git";
        let refused = guard_transport_with(Some(ssh), sentence).expect_err("the file is broken");
        assert!(refused.to_string().contains("line 7"), "{refused}");
        assert!(guard_transport_with(Some(ssh), || None).is_ok());
        for other in ["https://github.com/o/r.git", "/srv/git/local.git"] {
            assert!(
                guard_transport_with(Some(other), || { panic!("{other} read known_hosts") })
                    .is_ok()
            );
        }
        assert!(guard_transport_with(None, || panic!("no remote read known_hosts")).is_ok());
    }
}

#[cfg(test)]
mod resolver_assembly_tests {
    //! The rules between two legs of a plan: which failure is followed and
    //! which row it writes. No socket needed; the twin push is tested in
    //! `tests/end-to-end/rust/network/forge_twin_push.rs`.
    use super::*;
    use crate::vcs::resolver::{HostToken, SshProbe, SshSignals, TransportState};

    fn ssh_leg() -> Leg {
        Leg {
            way: Way::Configured,
            url: "git@github.com:acme/widgets.git".to_string(),
            transport: super::super::contact::Transport::Ssh,
            credential: LegCredential::Machine,
        }
    }

    fn twin_leg() -> Leg {
        Leg {
            way: Way::Twin,
            url: "https://github.com/acme/widgets.git".to_string(),
            transport: super::super::contact::Transport::Https,
            credential: LegCredential::Token(HostToken {
                token: "a-token".to_string(),
                kind: Some(ForgeKind::GitHub),
                login: None,
                source: Some("keychain".to_string()),
            }),
        }
    }

    fn plan_of(legs: Vec<Leg>, probe: SshProbe) -> Plan {
        Plan {
            host: "github.com".to_string(),
            legs,
            notes: Vec::new(),
            probe,
        }
    }

    fn with_candidates(candidates: usize) -> SshProbe {
        SshProbe {
            candidates,
            signals: SshSignals::default(),
            notes: Vec::new(),
        }
    }

    #[test]
    fn only_an_ssh_authentication_failure_is_followed_to_the_twin() {
        use super::super::contact::Failure;
        assert!(may_follow(&ssh_leg(), true, Failure::NeedsSignIn));
        assert!(!may_follow(&ssh_leg(), false, Failure::Offline));
        assert!(
            !may_follow(&ssh_leg(), false, Failure::NeedsSignIn),
            "an https 401 and an ssh refusal are the same state; only the raw error tells them apart"
        );
    }

    #[test]
    fn a_twin_is_followed_only_when_the_token_it_carried_was_refused() {
        use super::super::contact::Failure;
        assert!(may_follow(&twin_leg(), false, Failure::NeedsSignIn));
        for verdict in [
            Failure::NeedsOrgApproval,
            Failure::NoPushRights,
            Failure::RateLimited,
            Failure::Offline,
            Failure::TlsUntrusted,
            Failure::Denied,
            // a rejected ref and a fault of this checkout both arrive
            // as `error` (contact.rs wraps every failure of the closure)
            Failure::Error,
        ] {
            assert!(
                !may_follow(&twin_leg(), false, verdict),
                "{verdict:?} is an answer, not a reason for a second contact"
            );
        }
    }

    #[test]
    fn an_ssh_authentication_failure_writes_the_row_and_nothing_else_does() {
        crate::vcs::resolver::with_state_file(|_| {
            let plan = plan_of(vec![ssh_leg(), twin_leg()], with_candidates(1));
            remember_failure(&plan, &plan.legs[0], false);
            assert!(
                crate::vcs::resolver::recall("github.com").is_none(),
                "a timeout is not a refusal of a credential"
            );
            remember_failure(&plan, &plan.legs[0], true);
            let memory = crate::vcs::resolver::recall("github.com").expect("the row of rule 3b");
            assert_eq!(memory.state, TransportState::SshFailed);
        });
    }

    #[test]
    fn a_twin_that_carried_the_contact_records_why_the_ssh_side_did_not() {
        crate::vcs::resolver::with_state_file(|_| {
            // Nothing to offer over ssh at all: the row says so, and it
            // is the row that is dropped as soon as an agent appears.
            let plan = plan_of(vec![twin_leg()], with_candidates(0));
            remember_success(&plan, &plan.legs[0], Some("token"));
            let memory = crate::vcs::resolver::recall("github.com").expect("a row");
            assert_eq!(memory.state, TransportState::NoSshCredential);
            assert_eq!(memory.transport.as_deref(), Some("https"));

            // The machine DOES hold an ssh credential and the host
            // refused it: the same twin, a different reason.
            let plan = plan_of(vec![twin_leg()], with_candidates(2));
            remember_success(&plan, &plan.legs[0], Some("token"));
            assert_eq!(
                crate::vcs::resolver::recall("github.com").unwrap().state,
                TransportState::SshFailed
            );
        });
    }

    #[test]
    fn a_contact_that_presented_nothing_writes_no_row() {
        crate::vcs::resolver::with_state_file(|_| {
            let plan = plan_of(vec![ssh_leg()], with_candidates(1));
            remember_success(&plan, &plan.legs[0], None);
            assert!(crate::vcs::resolver::recall("github.com").is_none());
            remember_success(&plan, &plan.legs[0], Some("agent"));
            assert_eq!(
                crate::vcs::resolver::recall("github.com").unwrap().state,
                TransportState::SshWorked
            );
        });
    }

    /// Nothing else in the tree drops the row, so deleting this rule's body has
    /// to fail here.
    #[test]
    fn a_no_ssh_credential_row_is_dropped_when_the_machine_changes_under_it() {
        crate::vcs::resolver::with_state_file(|_| {
            let written = SshSignals {
                agent_socket: None,
                agent_identities: 0,
                keys: [("/home/scotty/.ssh/id_ed25519".to_string(), 111)]
                    .into_iter()
                    .collect(),
            };
            let row = |signals: &SshSignals| {
                crate::vcs::resolver::remember(
                    "github.com",
                    crate::vcs::resolver::HostMemory::new(TransportState::NoSshCredential)
                        .with_signals(signals.clone()),
                );
            };
            let probe = |signals: &SshSignals| SshProbe {
                candidates: 0,
                signals: signals.clone(),
                notes: Vec::new(),
            };

            row(&written);
            assert_eq!(
                fresh_memory("github.com", &probe(&written), true)
                    .expect("the row survives an unchanged machine")
                    .state,
                TransportState::NoSshCredential
            );

            let with_an_agent = SshSignals {
                agent_socket: Some("/tmp/agent.sock".to_string()),
                agent_identities: 2,
                ..written.clone()
            };
            assert!(fresh_memory("github.com", &probe(&with_an_agent), true).is_none());
            assert!(
                crate::vcs::resolver::recall("github.com").is_none(),
                "and the row is gone, not merely unread"
            );

            row(&written);
            let key_touched = SshSignals {
                keys: [("/home/scotty/.ssh/id_ed25519".to_string(), 222)]
                    .into_iter()
                    .collect(),
                ..written.clone()
            };
            assert!(fresh_memory("github.com", &probe(&key_touched), true).is_none());

            // `ssh-failed` (the forge's verdict) and `ssh-worked` (a fact about
            // the credential) keep their rows whatever the machine looks like;
            // neither is a claim about this machine's chain.
            for state in [TransportState::SshFailed, TransportState::SshWorked] {
                crate::vcs::resolver::remember(
                    "github.com",
                    crate::vcs::resolver::HostMemory::new(state).with_signals(written.clone()),
                );
                assert_eq!(
                    fresh_memory("github.com", &probe(&with_an_agent), true)
                        .expect("kept")
                        .state,
                    state
                );
            }
        });
    }

    /// An https or a local remote runs no probe at all, so the empty signals it
    /// carries are not evidence that the machine changed. Two projects on one
    /// host, one over ssh and one over https, are the normal case.
    #[test]
    fn a_remote_that_is_not_ssh_never_drops_the_ssh_row_beside_it() {
        crate::vcs::resolver::with_state_file(|_| {
            let written = SshSignals {
                agent_socket: Some("/tmp/agent.sock".to_string()),
                agent_identities: 1,
                keys: [("/home/scotty/.ssh/id_ed25519".to_string(), 111)]
                    .into_iter()
                    .collect(),
            };
            crate::vcs::resolver::remember(
                "github.com",
                crate::vcs::resolver::HostMemory::new(TransportState::NoSshCredential)
                    .with_signals(written)
                    .with_credential(super::super::contact::Transport::Https, "token"),
            );
            let memory = fresh_memory("github.com", &SshProbe::empty(), false)
                .expect("an https contact leaves the ssh row alone");
            assert_eq!(memory.credential.as_deref(), Some("token"));
            assert!(
                crate::vcs::resolver::used("github.com").is_some(),
                "and the sentence that says which credential joy used is still there"
            );
        });
    }

    /// The thread local ssh refusal is read and cleared, so one operation's
    /// leftover is never the next's. `clone` fails outside any plan and clears
    /// nothing, so clearing happens where the next leg starts.
    #[test]
    fn a_refusal_left_by_an_earlier_contact_is_not_this_leg_s() {
        let auth_failure = git2::Error::new(
            git2::ErrorCode::Auth,
            git2::ErrorClass::Ssh,
            "the forge refused this key",
        );
        crate::vcs::resolver::note_contact_error(
            super::super::contact::Transport::Ssh,
            &auth_failure,
        );
        // What the leg preamble does before the contact runs.
        crate::vcs::resolver::took_ssh_auth_failure();
        assert!(
            !crate::vcs::resolver::took_ssh_auth_failure(),
            "a stale refusal would send this operation to the twin and write a 24 hour row"
        );
    }

    #[test]
    fn a_machine_with_nothing_to_present_is_not_probed_at_all() {
        assert!(nothing_to_present(&plan_of(
            vec![ssh_leg()],
            with_candidates(0)
        )));
        assert!(
            !nothing_to_present(&plan_of(vec![twin_leg()], with_candidates(0))),
            "a token is something to present"
        );
        assert!(
            !nothing_to_present(&plan_of(vec![ssh_leg()], with_candidates(1))),
            "an ssh candidate is something to present"
        );
    }
}

#[cfg(test)]
mod one_contact_fetch_tests {
    use super::*;

    fn sh(args: &[&str], cwd: &Path) {
        let out = joy_process::command("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {:?}: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_clone_takes_the_chats_ref_along_and_changes_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin.git");
        sh(
            &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
            tmp.path(),
        );
        let seed = tmp.path().join("seed");
        sh(
            &["clone", origin.to_str().unwrap(), seed.to_str().unwrap()],
            tmp.path(),
        );
        std::fs::write(seed.join("a.txt"), "a").unwrap();
        sh(&["add", "."], &seed);
        sh(&["commit", "-m", "one"], &seed);
        sh(&["push", "origin", "main"], &seed);

        let auth = Auth::token("");
        let with_chats = |dest: &Path| {
            clone_and(
                origin.to_str().unwrap(),
                &auth,
                dest,
                CLONE_DEPTH_FULL,
                &[(CHATS_REF, CHATS_TRACKING_REF)],
                &mut |_| true,
            )
        };
        let refs = |dir: &Path| -> Vec<(String, String)> {
            let repo = git2::Repository::open(dir).unwrap();
            let refs = repo.references().unwrap();
            let mut refs: Vec<_> = refs
                .map(|r| {
                    let r = r.unwrap();
                    let tip = r.resolve().unwrap().target().unwrap();
                    (r.name().unwrap().to_string(), tip.to_string())
                })
                .collect();
            refs.sort();
            refs
        };
        let config = |dir: &Path| std::fs::read_to_string(dir.join(".git/config")).unwrap();

        let (plain, without) = (tmp.path().join("plain"), tmp.path().join("without"));
        clone_full(origin.to_str().unwrap(), &auth, &plain).unwrap();
        with_chats(&without).unwrap();
        assert_eq!(refs(&without), refs(&plain));
        assert_eq!(config(&without), config(&plain));

        std::fs::write(seed.join("chat"), "hello").unwrap();
        sh(&["checkout", "-q", "--orphan", "chats"], &seed);
        sh(&["add", "."], &seed);
        sh(&["commit", "-m", "a chat"], &seed);
        sh(&["push", "origin", &format!("chats:{CHATS_REF}")], &seed);
        let tip = ref_tip(&origin, CHATS_REF).unwrap();
        let with = tmp.path().join("with");
        with_chats(&with).unwrap();
        let mut expected = refs(&plain);
        expected.push((CHATS_TRACKING_REF.to_string(), tip.clone()));
        expected.sort();
        assert_eq!(refs(&with), expected);
        assert_eq!(config(&with), config(&plain));
        assert!(!with.join(".git/FETCH_HEAD").exists());
        let repo = git2::Repository::open(&with).unwrap();
        repo.find_commit(git2::Oid::from_str(&tip).unwrap())
            .expect("the chats' objects came along");

        let nowhere = tmp.path().join("nowhere.git");
        let failure = |extra: &[(&str, &str)]| {
            clone_and(
                nowhere.to_str().unwrap(),
                &auth,
                &tmp.path().join("never"),
                CLONE_DEPTH_FULL,
                extra,
                &mut |_| true,
            )
            .expect_err("nothing to clone")
            .to_string()
        };
        assert_eq!(failure(&[(CHATS_REF, CHATS_TRACKING_REF)]), failure(&[]));
    }

    /// A ref the forge has not got takes its stale tracking ref away; a branch
    /// the forge has not got is a fault.
    #[test]
    fn the_branch_and_the_chats_ref_come_in_one_contact() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin.git");
        let clone = tmp.path().join("clone");
        sh(
            &["init", "--bare", "-b", "main", origin.to_str().unwrap()],
            tmp.path(),
        );
        let seed = tmp.path().join("seed");
        sh(
            &["clone", origin.to_str().unwrap(), seed.to_str().unwrap()],
            tmp.path(),
        );
        std::fs::write(seed.join("a.txt"), "a").unwrap();
        sh(&["add", "."], &seed);
        sh(&["commit", "-m", "one"], &seed);
        sh(&["push", "origin", "main"], &seed);
        sh(
            &["clone", origin.to_str().unwrap(), clone.to_str().unwrap()],
            tmp.path(),
        );
        std::fs::write(seed.join("b.txt"), "b").unwrap();
        sh(&["add", "."], &seed);
        sh(&["commit", "-m", "two"], &seed);
        sh(&["push", "origin", "main"], &seed);
        let origin_repo = git2::Repository::open(&origin).unwrap();
        let tip = origin_repo.refname_to_id("refs/heads/main").unwrap();
        origin_repo.reference(CHATS_REF, tip, true, "test").unwrap();
        drop(origin_repo);

        let auth = Auth::token("");
        let tips = fetch_branch_and(&clone, &auth, &[(CHATS_REF, CHATS_TRACKING_REF)]).unwrap();
        assert_eq!(tips, vec![Some(tip)]);
        assert_eq!(
            ref_tip(&clone, "refs/remotes/origin/main").as_deref(),
            Some(tip.to_string().as_str())
        );
        assert_eq!(
            ref_tip(&clone, CHATS_TRACKING_REF).as_deref(),
            Some(tip.to_string().as_str())
        );
        assert_eq!(
            branch_refs(&clone).unwrap(),
            (
                "refs/heads/main".to_string(),
                "refs/remotes/origin/main".to_string()
            )
        );

        git2::Repository::open(&origin)
            .unwrap()
            .find_reference(CHATS_REF)
            .unwrap()
            .delete()
            .unwrap();
        let tips = fetch_branch_and(&clone, &auth, &[(CHATS_REF, CHATS_TRACKING_REF)]).unwrap();
        assert_eq!(tips, vec![None]);
        assert_eq!(ref_tip(&clone, CHATS_TRACKING_REF), None);

        sh(&["checkout", "-q", "-b", "elsewhere"], &clone);
        let e = fetch_branch_and(&clone, &auth, &[]).expect_err("no such branch on the forge");
        assert!(e.to_string().contains("not found on the forge"), "{e}");
    }
}
