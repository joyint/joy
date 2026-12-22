// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The one headless git engine for forge sync (JOY-0265-D7), over git2
//! (JP-0034-A2: one git engine everywhere; gix cannot push). Grown from
//! the platform's runtime-checkout layer and shared by the platform, the
//! desktop app, and everything else that syncs a checkout with a forge.
//!
//! There is ONE mechanic under the vcs roof now
//! (JOY-01FD-ED): everything is this engine. The CLI verbs in [`super`]
//! used to run the git BINARY so that a person's hooks and config would
//! fire; they run here instead, because a machine without a git binary
//! has to work too. What the binary did for them is done in process: the
//! item rule, the path scoped commits, and the hook
//! chaining that keeps a person's own hooks running.
//!
//! FETCH_HEAD is never written or read here. It is the one file git
//! updates without a lock, and sharing it tore syncs apart twice: a
//! chats fetch of a ref the forge does not have left it EMPTY (read as
//! "corrupted loose reference", JP-00DB-61), and an app worker racing
//! the user's own `git pull` produced "Cannot rebase onto multiple
//! branches" (JAPP-0198-EA). Fetches update the remote-tracking ref
//! only, and fast-forwards read THAT.

use std::path::{Path, PathBuf};

use crate::host::HostKind;

/// The forge family a host belongs to, as far as authentication goes.
/// It comes from the plugin that claims the host
/// (`claims`), and from the engine's own table for the three hosts
/// every joy knows when no plugin claimed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeKind {
    GitHub,
    /// GitHub Enterprise Server. The same shape as github.com on a
    /// host name that says nothing about it, which is why the claim
    /// matters: without it the first attempt is a guess.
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

    /// The user name this forge expects beside an access token.
    ///
    /// Every forge takes the token as the PASSWORD; each one wants its
    /// own name in front of it. GitHub documents `x-access-token`,
    /// GitLab requires `oauth2` (doc/api/oauth2.md:409-417), and the
    /// Gitea family takes the token as the password under any name and
    /// is given `oauth2` too (forgejo services/auth/method/util.go:60-67).
    pub fn token_user(self) -> &'static str {
        match self {
            ForgeKind::GitHub | ForgeKind::GitHubEnterprise => "x-access-token",
            ForgeKind::GitLab | ForgeKind::Gitea => "oauth2",
        }
    }
}

/// The engine's own table, for github.com, gitlab.com and codeberg.org
/// and for nothing else ("Engine fallback table for
/// github.com, gitlab.com and codeberg.org only").
///
/// There is no guess by name here, and that is the point. A
/// substring rule would classify a Gitea reachable at
/// `github.internal.example` as GitHub Enterprise, send it
/// `x-access-token` and, because the second shape is offered only to a
/// host no table knows, never offer it `oauth2` either: a valid token
/// would look refused. That is exactly what the deleted
/// `basic_auth_user` did with `lower.contains("gitlab")`. A
/// self-hosted host is identified by the plugin that claims it
/// (`claims`), never by its name.
///
/// The sub-domain form is part of the table because the two public
/// forges answer ssh under one: ssh.github.com is github.com and
/// altssh.gitlab.com is gitlab.com.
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

/// The user name to send beside an access token for this host.
///
/// The shape "token as the user name with an EMPTY password" is never
/// sent. It is what joy sent to Codeberg and to every
/// unknown host until now; on GitLab it always fails and counts
/// towards the failed-authentication ban, and on Codeberg it produced
/// "server requires authentication that we do not support" for a token
/// that would have been accepted (JP-00D8-94). An unknown host gets
/// `oauth2`, the name GitLab requires, the Gitea family accepts and
/// GitHub ignores.
pub fn token_user(host: &str, claimed: Option<ForgeKind>) -> &'static str {
    claimed
        .or_else(|| known_forge_kind(host))
        .map(ForgeKind::token_user)
        .unwrap_or("oauth2")
}

/// Whether the libgit2 this build links can reach an https or ssh
/// remote at all.
///
/// The `forge-net` feature is what compiles the two transports in, and
/// a build without it answers every contact with "unsupported URL
/// protocol", which is a fault of the BUILD and not of the person's
/// network, credential or host. Callers use it to say that once, in
/// plain words, instead of letting the classifier read a packaging
/// mistake as `error`.
pub fn transports_available() -> bool {
    let version = git2::Version::get();
    version.https() && version.ssh()
}

/// How this checkout talks to its forge.
///
/// The platform authenticates with the account's OAuth token; the
/// desktop app with whatever the person's machine holds (ssh-agent,
/// credential helper). One enum instead of two engines, so every
/// caller gets the same retry discipline and the same honest errors.
///
/// Two of the four variants carry a host fact the other two default:
/// the forge kind a plugin claimed and the host kind.
/// They are separate variants and not fields so that
/// every caller written before the resolver keeps compiling and keeps
/// working, under the quiet defaults.
#[derive(Clone)]
pub enum Auth {
    /// A forge access token (platform), for a host whose forge kind
    /// joy reads from the host name.
    Token(String),
    /// A forge access token for a host whose forge kind a plugin
    /// claimed: the credential has the right shape on the FIRST
    /// attempt, which is what a GitHub Enterprise Server host whose
    /// name says nothing needs.
    ClaimedToken(String, ForgeKind),
    /// The machine's own credentials (desktop), for a host that has
    /// not said who it is. Defaults to [`HostKind::Background`], the
    /// quiet one: a host that never named its kind must not be handed
    /// a prompt nobody will answer.
    Local,
    /// The machine's own credentials for a host that named its kind:
    /// the whole prompt rule hangs off
    /// this word.
    LocalAs(HostKind),
}

/// How long a forge contact waits on a silent forge, set once for the
/// process (JP-0115-EC). Codeberg's own proxy answered 504 after 30
/// seconds of silence on 2026-09-03, and until then libgit2 waited with
/// it; every contact in the loop paid the full thirty. A forge that has
/// not accepted the connection after ten seconds, or has sent nothing for
/// fifteen, is not answering; a slow but living transfer keeps sending
/// and is not touched by either bound. Both are socket bounds, not a cap
/// on the transfer as a whole.
const CONNECT_BOUND_MS: i32 = 10_000;
const SILENCE_BOUND_MS: i32 = 15_000;

/// joy's OWN bound on one contact, for the transport that reads neither
/// of the two above (WinHTTP; see [`over_plan`]). It stands
/// BEHIND the socket bounds, so it is wider than either of them, and it
/// is a silence bound like them: a transfer that keeps arriving keeps
/// the contact alive however long it takes, and a person answering a
/// prompt holds it open (`super::bound::hold`).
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

/// What a forge contact's libgit2 error means, for the person
/// (JOY-0295-36). The error is handed to the classifier
/// WHOLE - code, class, status number and message - because joy used to
/// pass `e.message()` alone and prefix "(offline?)" onto it, which made
/// a 404 over https read as "no connection to github.com". The plain
/// sentence comes back from the state; libgit2's own words go to the
/// detail line and never to a surface.
fn contact_failed(
    url: &str,
    direction: super::contact::ContactDirection,
    e: git2::Error,
) -> anyhow::Error {
    let transport = super::contact::transport_of(url);
    // The two facts the RESOLVER reads, and it reads them off the raw
    // error before anyone classifies it: whether
    // this was an ssh authentication failure, which is the one refusal
    // that sends a contact to the twin.
    super::resolver::note_contact_error(transport, &e);
    // WHAT JOY PUT ON THE WIRE for this contact, which is what the rule
    // asks for and what the field is documented as. It used to be the
    // coarse claim an `Auth` can make before a contact: `Auth::Local`
    // claims a credential for every host, and a contact that ended in
    // `Cred::default()` (which is "I have nothing") was then handed to
    // the classifier as one that presented the machine's own credential.
    let credential = super::contact::presented_source()
        .unwrap_or(super::contact::CredentialSource::NonePresented);
    let mut evidence = super::contact::ContactEvidence::new(e, url, direction, credential);
    // The proxy THIS contact really went through: a 407 names
    // the proxy and never the forge, and the name is joy's own
    // decision, so it travels in the cell `proxy::options_for` filled
    // rather than through fifteen call sites.
    if let Some(proxy) = super::proxy::current() {
        evidence = evidence.through_proxy(proxy);
    }
    // "A 401 invalidates the cache immediately and triggers one re
    // ask." The one re-ask is the next operation's own plan; nothing
    // here loops.
    if super::contact::wants_token_refresh(&evidence) {
        super::resolver::invalidate_facts(&evidence.host);
    }
    super::contact::failed(&evidence)
}

/// THE proxy options of one contact, with the refusal of a
/// proxy joy cannot speak to turned into the failure the caller
/// returns. No socket is opened for a refused proxy.
fn proxy_for(url: &str, repo: Option<&git2::Repository>) -> anyhow::Result<super::proxy::Proxy> {
    super::proxy::options_for(url, repo).map_err(|refused| anyhow::anyhow!("{refused}"))
}

/// The remote URL a contact travels over, for the evidence above.
fn remote_url_of(remote: &git2::Remote<'_>) -> String {
    remote.url().unwrap_or_default().to_string()
}

/// Note a credential the callback really handed to libgit2, and hand it
/// on unchanged. A callback arm that ends in `Cred::default()` (which
/// is "I have nothing to offer") notes nothing, so joy never remembers
/// an anonymous contact as a credential that worked (it is what
/// tells a 404 that means "no such repository" from a 404 that means
/// "your organisation has not approved Joy").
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
    /// The credential source of this contact in the four words the
    /// transport memory keeps (`agent`, `key`, `helper`, `token`).
    /// [`super::contact::CredentialSource`] has no word for a key FILE,
    /// and the sentence a person reads about their own machine should
    /// not call their `~/.ssh/id_ed25519` an agent.
    static USED_CREDENTIAL: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
}

/// The word the last credential of THIS contact carried, read and
/// cleared.
fn take_used_credential() -> Option<&'static str> {
    USED_CREDENTIAL.with(|used| used.take())
}

impl Auth {
    /// A token for a host joy identifies by its name.
    pub fn token(token: impl Into<String>) -> Self {
        Auth::Token(token.into())
    }

    /// Whether a credential rides with a contact under this auth, which
    /// is what decides its request weight: a credentialed
    /// request to a private repository is answered 401 once and
    /// replayed, so it costs one request more than an anonymous one.
    fn credentialed(&self) -> bool {
        match self {
            Auth::Token(token) | Auth::ClaimedToken(token, _) => !token.is_empty(),
            Auth::Local | Auth::LocalAs(_) => true,
        }
    }

    /// The queue this credential's contacts stand in (JP-0169-C8): a
    /// fingerprint of the token, never the token, and nothing for the
    /// machine's own credentials, which are one identity per machine
    /// and keep the host's queue.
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

    /// A token for a host a plugin claimed, whose shape is therefore
    /// right on the first attempt.
    pub fn token_for(token: impl Into<String>, forge: ForgeKind) -> Self {
        Auth::ClaimedToken(token.into(), forge)
    }

    /// The machine's own credentials, for a host that names its kind.
    pub fn local(kind: HostKind) -> Self {
        Auth::LocalAs(kind)
    }

    /// Who is at the other end. A token host is the
    /// platform or a worker, which is never asked anything.
    pub fn host_kind(&self) -> HostKind {
        match self {
            Auth::Token(_) | Auth::ClaimedToken(..) => HostKind::Background,
            Auth::Local => HostKind::default(),
            Auth::LocalAs(kind) => *kind,
        }
    }

    /// Whether this caller resolves: `Auth::Local` is "the
    /// machine's own credentials", and the machine is what the resolver
    /// is about. A caller that already holds a token (the
    /// platform) makes one contact over the remote it was given.
    fn is_local(&self) -> bool {
        matches!(self, Auth::Local | Auth::LocalAs(_))
    }

    /// The forge kind a plugin claimed for this host, if any.
    fn claimed_kind(&self) -> Option<ForgeKind> {
        match self {
            Auth::ClaimedToken(_, forge) => Some(*forge),
            _ => None,
        }
    }

    /// The credentials callback for this host, as the closure itself.
    ///
    /// It is built here and not inside [`Auth::callbacks`] so that it
    /// can be driven the way libgit2 drives it: git2 0.21 keeps the
    /// installed callback in a private field
    /// (remote_callbacks.rs:20-29), so a `RemoteCallbacks` cannot be
    /// asked what it would answer, and the shape decision
    /// would have no test.
    /// The resolver under this `Auth`'s own host kind. Every contact
    /// goes through [`Auth::callbacks_as`], which states the kind; this
    /// is the shape tests' door to the closure, which git2 0.21 keeps
    /// in a private field of `RemoteCallbacks` (remote_callbacks.rs:20-29)
    /// and never hands back.
    #[cfg(test)]
    fn credential_source(
        &self,
        source: CredSource,
    ) -> impl FnMut(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error> + 'static
    {
        self.credential_source_as(self.host_kind(), source)
    }

    /// [`Auth::credential_source`] for a host kind that is not this
    /// `Auth`'s own. A leg of the resolver's plan carries a token the
    /// connector handed out (which would read as `Background`), while
    /// the person behind the operation has not changed: the prompt rule
    /// hangs off the CALLER's kind, not off the credential the
    /// leg happens to use.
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
            // (`super::bound`): a credential dance can take longer than
            // the silence bound when a helper opens a window.
            super::bound::heartbeat();
            // Honour the `allowed` mask. Without this, an
            // insteadOf rewrite to ssh answers "authentication
            // callback returned unsupported credentials type"
            // (ssh_libssh2.c:415-418) and the person is told the token
            // is wrong.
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
                        // The chain's sentence would otherwise name
                        // only what came after the token.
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

    /// THE callbacks of one contact. Both slots are filled here and
    /// nowhere else: the credential resolver, and the ONE
    /// `certificate_check` closure, which git2 0.21 holds one
    /// of per contact (remote_callbacks.rs:27) and which decides the
    /// ssh host key and lets libgit2 decide the TLS chain.
    fn callbacks(&self, source: CredSource) -> git2::RemoteCallbacks<'static> {
        self.callbacks_as(self.host_kind(), source)
    }

    /// [`Auth::callbacks`] for a stated host kind; see
    /// [`Auth::credential_source_as`].
    fn callbacks_as(&self, kind: HostKind, source: CredSource) -> git2::RemoteCallbacks<'static> {
        bound_forge_waits();
        let mut callbacks = git2::RemoteCallbacks::new();
        // built before the resolver takes `source`: both read the
        // remote URL as the person configured it, which is what carries
        // the port and the `Host` alias
        let trust = super::certificates::check(kind, source.configured.clone());
        callbacks.credentials(self.credential_source_as(kind, source));
        callbacks.certificate_check(trust);
        beating(&mut callbacks);
        callbacks
    }
}

/// Every callback libgit2 has that says "the forge is still talking to
/// us", wired to the heartbeat of [`super::bound`].
///
/// This is what makes joy's own bound a SILENCE bound rather than a cap
/// on the operation: while bytes keep arriving the heartbeat keeps
/// moving and the bound never runs out, and a transfer that stops dead
/// is given up on after the same wait libgit2's socket bound would have
/// used. Only the slots joy does not fill itself are taken here; the
/// two it does fill (`credentials`, `certificate_check`) beat inside
/// their own closures, and a caller that replaces `transfer_progress`
/// (the clone) beats inside its own.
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

/// The other of the two names, for the one host joy knows nothing
/// about. The empty-password shape is not one of the two.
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

/// What was handed over last. libgit2 re-enters the credentials
/// callback while the answer is `GIT_EAUTH` (ssh_libssh2.c:855-880),
/// so a second call IS the refusal of the first answer, and the only
/// place joy can see one from inside the callback.
enum Presented {
    Agent,
    Key(PathBuf),
    Helper,
}

/// The resolver for one contact: built on the first
/// callback invocation from the URL libgit2 is really contacting
/// (after insteadOf and after a redirect), then walked one candidate
/// per re-entry. There is no three-attempt cap any more, only the
/// length of the chain.
struct LocalChain {
    kind: HostKind,
    /// Notes from before the chain was built (the token the forge
    /// refused), so that the one sentence at the end names everything
    /// that was tried and not only the ssh and helper half.
    prelude: Vec<String>,
    state: Option<ChainState>,
}

struct ChainState {
    kind: HostKind,
    host: String,
    /// The user name, decided once and never changed: libgit2 keeps
    /// the first one for the whole contact (ssh_libssh2.c:865).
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
    /// The agent step was offered BLIND: joy's own probe found no agent
    /// and the Windows carve out offered one anyway. A refusal
    /// then says no agent answered, because none was known to be there;
    /// saying "the agent's identities were refused" in the same
    /// sentence that says joy does not know what the agent holds is a
    /// contradiction a person cannot act on (JOY-02A7-A2 finding 6).
    blind_agent: bool,
    /// `SSH_AUTH_SOCK` pointed at this host's `IdentityAgent`, for as
    /// long as this contact lasts. Dropped with the chain, which is
    /// dropped with the callbacks of this contact, so the socket of a
    /// `Host work` does not follow every later github.com contact of
    /// the same desktop process.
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

    /// Add something the person should read in the final sentence.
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
                    // nothing to offer: NOT a credential, so it is not
                    // noted as one ([`presented`])
                    return git2::Cred::default();
                }
                // Typed, not a bare sentence: an exhausted chain means
                // this machine has no credential for this host, which
                // is `needs_sign_in` and never "the forge answered with
                // an error" (JOY-02A7-A2 finding 5).
                // `Error::from_str` carried class `Invalid` and the
                // generic code, so the classifier had nothing to read
                // and a person with no login was told to debug their
                // forge. The class follows the transport, because the
                // ssh branch of the classifier reads the class and the
                // https branch reads the transport.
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
                        // The rule knows four sources and no fifth: a key
                        // file is the machine's own ssh credential, the
                        // same branch of the classifier the agent is on.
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
                    // A host joy cannot reach at all. The contact is
                    // refused before this by `guard_transport`; this
                    // is the second line of defence, for a URL that
                    // only appeared after an insteadOf rewrite.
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
            // "refused" only where joy knows there was something to
            // refuse. Where the agent was offered blind (the Windows
            // carve out), nothing is known about what it holds,
            // and the honest sentence is that nobody answered.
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

    /// Everything joy tried and everything it could not try, in one
    /// sentence. This is what the person reads instead of libgit2's
    /// "error authenticating".
    fn exhausted(&self) -> String {
        let mut sentence = format!("no usable credential for {}", self.host);
        if !self.notes.is_empty() {
            sentence.push_str(": ");
            sentence.push_str(&self.notes.join("; "));
        }
        sentence
    }
}

/// Refuse a remote joy cannot speak to BEFORE libgit2 opens a socket.
/// A host behind `ProxyCommand` or `ProxyJump` would
/// otherwise be contacted directly and fail with a DNS or connect
/// error that names the wrong cause.
fn guard_transport(url: Option<&str>) -> anyhow::Result<()> {
    guard_transport_with(url, super::known_hosts::user_file_refusal)
}

/// [`guard_transport`] with the known_hosts verdict handed in.
///
/// The production verdict is read once per process from the machine's
/// own `~/.ssh/known_hosts` ([`super::known_hosts::user_file_refusal`],
/// a `OnceLock` around the real HOME), which is exactly what a test
/// cannot arrange. The rule this guard carries is the branch, not the
/// reading, so the branch is a function of two arguments and the
/// reading is passed in.
fn guard_transport_with(
    url: Option<&str>,
    known_hosts_refusal: impl FnOnce() -> Option<String>,
) -> anyhow::Result<()> {
    if let Some(sentence) = url.and_then(super::ssh_config::refusal_for_url) {
        anyhow::bail!("{sentence}");
    }
    // An ssh contact reads `~/.ssh/known_hosts` inside libgit2 before
    // joy's own callback runs, and ONE line libssh2 cannot parse makes
    // it discard the whole file and end the connection with "error
    // reading known_hosts". Said here, once per process, with
    // the line number. Only an ssh contact reads that file at all, so
    // no other transport pays for the check.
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

/// The remote joy really contacts for this checkout: the configured
/// one ([`origin_or_first`]), refused when joy cannot speak to it at
/// all, and dialled at the address the person's ssh config names.
///
/// libgit2 reads no ssh config and opens the socket itself from the
/// URL, so `git@work:owner/repo.git` with `Host work / HostName
/// git.example.com / Port 2222` would be looked up as the literal
/// name `work` on port 22 and fail with a DNS error.
/// Where the config renames the host or moves the port, joy therefore
/// hands libgit2 an anonymous remote on the real address. The
/// configured remote and `.git/config` are never touched, and a remote
/// the config does not rename is returned exactly as it is, so the
/// named remote (with its refspecs) stays the normal case.
fn contact_remote(
    repo: &git2::Repository,
    direction: super::contact::ContactDirection,
) -> anyhow::Result<git2::Remote<'_>> {
    let remote = origin_or_first(repo)?;
    guard_remote(&remote)?;
    let Some(configured) = remote.url().ok().map(str::to_string) else {
        return Ok(remote);
    };
    // git honours `remote.<name>.pushurl` for a push, and libgit2 only
    // half does: `git_remote__urlfordirection` picks the TRANSPORT from
    // the push url and the local transport then pushes to
    // `remote->url` (transports/local.c:396-397). A remote with an
    // https url and a path push url - the shape a person uses to keep a
    // push on the machine while the fetch url names the forge - fails
    // there with "failed to resolve path <the https url>". Dialling the
    // push url itself is what git does, and it makes the two agree.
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
        // Nothing to change: the CONFIGURED remote, so its refspecs and
        // its tracking refs still stand.
        (None, None) => Ok(remote),
        (push, dialled) => {
            let url = dialled.or(push).unwrap_or(url);
            drop(remote);
            repo.remote_anonymous(&url).map_err(err)
        }
    }
}

/// Whether an `insteadOf` rule rewrites this URL, in which case joy
/// leaves the address alone.
///
/// libgit2 applies those rules itself, to the URL as CONFIGURED
/// (remote.c:254-255, :509-510), and git applies them before ssh ever
/// reads its config. joy's own `HostName` rewrite runs before libgit2
/// builds the remote, so it would hide such a rule and dial the alias's
/// `HostName` where the person meant the rule's target. Which rule wins
/// (the longest prefix) is the resolver's prediction; the question
/// here is only whether there is one at all.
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

/// `origin`, or the first configured remote — a checkout the product
/// made always has `origin`, but a repo a person wired by hand may not
/// (the desktop opens those too).
/// The item reference rule, applied to a commit the ENGINE
/// writes for a host that has nobody to ask: the platform's job and
/// item writes, the seeding paths, the agent fallback commit.
///
/// libgit2 runs no hooks, so `.joy/hooks/commit-msg` never sees these
/// messages and the rule it enforces for a person's `git commit` would
/// be enforced for nobody. It warns and proceeds here, because a
/// refusal would strand a write that already happened; the
/// commands a person runs refuse instead.
fn warn_about_a_missing_item(repo_dir: &Path, message: &str) {
    let Some(acronym) = crate::store::load_project(repo_dir)
        .ok()
        .and_then(|project| project.acronym)
    else {
        return;
    };
    crate::commit_msg::warn_unless_referenced(message, &acronym);
}

/// The external clean/smudge filter `.gitattributes` puts on `path`,
/// if any (the clean filter rule).
///
/// libgit2 runs NO filter program: `filter=lfs` on a path means a git
/// commit stores a pointer and a libgit2 commit stores the file's whole
/// content, which breaks the repository quietly and is only noticed by
/// the next person who clones it. joy therefore refuses such a path
/// instead of writing it wrong.
fn external_filter(repo: &git2::Repository, path: &Path) -> Option<String> {
    repo.get_attr(path, "filter", git2::AttrCheckFlags::default())
        .ok()
        .flatten()
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The refusal for the paths [`external_filter`] named, in the words
/// the person needs to act: which paths, which filter, and what to do
/// with them instead.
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

/// The paths a commit of `index` would write that an external content
/// filter governs, refused by name.
///
/// The question is asked of the paths the commit really carries, which
/// is the index against the parent's tree: a deletion writes no content
/// and is not one of them, and a filtered path nobody staged is none of
/// this verb's business.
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

/// The paths this checkout has staged or changed OUTSIDE `pathspecs`:
/// what a person had going that a scoped joy commit did not take.
///
/// Tracked paths only, index against HEAD and worktree against index.
/// Untracked files are no answer to "was something of yours skipped":
/// `git add -A` would have taken them, but a build directory and an
/// editor's scratch file make that sentence true in nearly every real
/// repository, which is how a true sentence becomes noise. A checkout
/// this cannot read answers nothing rather than guessing, for the same
/// reason: [`worktree_dirty`] answers `true` on an unreadable checkout
/// because it must never delete on doubt, and a SENTENCE must never be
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

/// The process state libgit2 needs before joy reads anything through it:
/// git's system config rule below, and the one TLS trust decision.
/// Every entry into libgit2 in this file calls this FIRST, and
/// that includes every call that only reads git config, because the
/// first of the two decides what git config even is.
fn git_environment() {
    git_config_environment();
    // The one process wide TLS trust decision, which must run
    // before the first contact and does so here, because every entry
    // into libgit2 passes through this function. It reads git config,
    // so it runs after the search path above is settled.
    crate::apply_ca_locations();
}

/// git's own rule for its system config, which libgit2 does not know: with
/// `GIT_CONFIG_NOSYSTEM` true, the system-wide gitconfig is not read
/// (git-config(1)). libgit2 always adds it, so a script that isolates
/// HOME and sets the variable still found an identity from the machine's
/// /etc/gitconfig in joy, where git itself found none (JOY-028D-46).
/// The search path is process state, so it is changed only when the
/// variable changes, under one lock.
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

/// Open the repository that holds `dir` (`discover`, not `open`): the
/// desktop opens project roots that may sit inside a larger repo, and
/// for an exact root (every platform checkout) discover is the same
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
    /// The remote URL as the person configured it.
    ///
    /// libgit2 hands the callback the URL it is DIALLING, which after
    /// joy's own `HostName` rewrite ([`contact_remote`]) names the real
    /// host. The `Host work` block that produced that rewrite, and with
    /// it the `IdentityFile`, the `IdentityAgent` and the `User` the
    /// person wrote under it, would then be invisible to the chain.
    configured: Option<String>,
}

/// The source for a contact on a repository: its config, and the URL
/// of the remote the contact runs over ([`origin_or_first`]).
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
    /// Nothing to read: no config and no configured remote. What the
    /// shape tests hand the resolver, so that the decision under test
    /// is the one the URL and the claim make.
    #[cfg(test)]
    fn none() -> CredSource {
        CredSource {
            config: None,
            configured: None,
        }
    }
}

// ---- the resolver, assembled --------------------

use super::resolver::{Leg, LegCredential, Plan, Way};

/// The candidate order for one operation on this checkout.
///
/// A caller that already holds a credential (the platform's token)
/// keeps the engine exactly as it was: one contact over the configured
/// remote. Only `Auth::Local` resolves, which is what the rule means by
/// "its body becomes a resolver".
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
    // A caller with its own credential, and a remote with no forge
    // behind it (a path, a `file://` URL, the unauthenticated git
    // protocol), both take the engine as it was: one contact over the
    // remote that was configured. Asking a connector about a directory
    // would spawn three processes per contact and learn nothing.
    let transport = super::contact::transport_of(&url);
    if !auth.is_local() || transport == super::contact::Transport::Local {
        return Ok(Plan::single(&url, LegCredential::Machine));
    }
    let host = super::contact::host_of(&url);
    let over_ssh = transport == super::contact::Transport::Ssh;
    // Trigger (a), established BEFORE the contact: has this
    // machine any ssh credential for the host at all?
    let probe = if over_ssh {
        super::resolver::probe_ssh(&host, Some(&url), auth.host_kind())
    } else {
        super::resolver::SshProbe::empty()
    };
    let memory = fresh_memory(&host, &probe, over_ssh);
    // A host ssh already worked for never goes to the twin, whatever
    // tokens exist, so no connector is asked for one. A
    // person who reaches their forge over ssh is never sent through a
    // sign in door for a credential the contact would not use.
    let ssh_works = memory
        .as_ref()
        .is_some_and(|memory| memory.state == super::resolver::TransportState::SshWorked);
    // The connector is asked per HOST and not per contact; the
    // answer of the last five minutes is what a 1 Hz poll reads.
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

/// This host's memory row, unless one of the facts it was written under
/// has changed (an agent that appears, an identity that
/// appears, a key file whose mtime moved).
///
/// `over_ssh` says whether THIS operation's remote is an ssh one, and it
/// is what makes the comparison honest. Only an ssh operation runs the
/// probe; every other transport is handed `SshProbe::empty()`, whose
/// signals hold no key file at all, while a row written from an ssh
/// contact carries the six identity files `ssh_auth::identity_files`
/// names. The two can never compare equal, so an https remote on the
/// same host would drop the row of the ssh remote beside it and the
/// machine would forget which credential reached that forge.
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

/// The `Auth` of one connector token, however it reached this call: a
/// leg's own credential, or R2's renewed one for the SAME leg tried
/// again.
fn auth_of_token(token: &super::resolver::HostToken) -> Auth {
    match token.kind {
        Some(kind) => Auth::token_for(token.token.clone(), kind),
        None => Auth::token(token.token.clone()),
    }
}

/// The remote one leg dials. The configured leg goes through
/// [`contact_remote`], so the ssh config's `HostName` still applies; the
/// twin is an anonymous remote on an address that is never written into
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

/// Run one operation over the legs of its plan.
///
/// At most two contacts, each with its own turn of the host's
/// budget (the throttle is charged per contact, with the verb it
/// already receives), and the second only when the first's failure is
/// one it may follow.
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
    // joy's OWN bound on a contact, for the build whose transport has
    // none (`super::bound`). On Windows the https transport is WinHTTP,
    // which hardcodes an infinite receive timeout and reads neither of
    // the two libgit2 options `bound_forge_waits` sets
    // (winhttp.c:381-382, :423, :785-786, :856), so a forge that
    // accepts the connection and then says nothing holds the contact
    // for ever. Everywhere else the socket bounds fire inside libgit2
    // and this stands behind them; the work runs on a thread of its own
    // in both cases, so one code path is proven by every test run.
    let bounded = super::bound::within_silence(&host, verb, CONTACT_BOUND, move || {
        over_plan_inner(&repo_dir, &auth, verb, direction, poll, work)
    });
    bounded.unwrap_or_else(|| Err(nobody_answered(&host, verb)))
}

/// The failure of a contact joy gave up on: the state is `offline`,
/// because nobody answered, and the detail says who decided that. The
/// words are joy's own, because libgit2 said nothing at all.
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

/// R2/R3's own failure (operator rule 2026-09-30): the engine asked the
/// connector to renew a token after a 401, and joy's own side or the
/// wire's failed that attempt - a transport failure, the lock still
/// busy after the one extra wait, or the connector could not be spoken
/// to at all. The state is `offline`, on purpose and never
/// `needs_sign_in`: the forge never got a chance to refuse anything, and
/// a failure that was never the person's must never send them at a sign
/// in door.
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
    // "If neither transport has a credential, the probe is not run
    // at all and the state is `needs_sign_in`, never `no_push_rights`."
    // This is the Windows case rule 5, where WinCNG reads no
    // openssh-key-v1 file and the machine has no token either: a probe
    // would come back "the forge refuses you" for a person who is
    // simply not signed in, and the banner would offer the wrong action.
    // Only a caller that resolves has a probe to read: every other one
    // gets `Plan::single`, whose probe is empty because none was ever
    // RUN, and an ssh remote plus a token holding caller would be
    // refused here without a socket being opened.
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
    // The project root a renewal asks the connector under (R2): the same
    // one `contact_plan` read `host_facts` under a moment ago, so the
    // cache a renewal writes is the cache the NEXT contact on this host
    // reads.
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
                // R2 (operator rule 2026-09-30): a token that worked
                // before, refused with a 401 on THIS leg, is worth one
                // renewal before the failure stands. The retry is the
                // SAME leg, never the next one in the plan - `may_follow`
                // below decides whether a DIFFERENT leg is worth trying,
                // and this is not that question, and it is spent at most
                // once: the renewed credential either works or it does
                // not, and a second 401 on the SAME leg is not asked
                // about again.
                if leg.credential.is_token() && super::contact::wants_retry(&e) {
                    // `leg.url` and not the plan's originally CONFIGURED
                    // remote: for the common shapes (a configured https
                    // remote, or an ssh remote whose twin is the only
                    // leg) the two are the same string. Where they are
                    // not - an ssh remote with both a machine leg and a
                    // twin leg - the cache [`resolver::renew_token`]
                    // writes keys on the twin's own url, so the very
                    // next operation's `host_facts` (keyed on the
                    // CONFIGURED remote) asks the connector once
                    // more instead of reading this renewal back. That
                    // costs one extra connector call, never a wrong
                    // token or a lost renewal, and keeping the plan's
                    // configured url on hand for every caller of this
                    // function only to save that one call was not worth
                    // the field.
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
                        // R3: joy's own failure while trying to renew -
                        // never the forge's refusal - must never stand as
                        // `needs_sign_in`. The original 401 is replaced
                        // with the honest story: the forge could not be
                        // reached to say either way.
                        super::resolver::Renewal::Unreachable => {
                            e = renewal_unreachable(&plan.host);
                        }
                        // A clean, definite answer that is not a token
                        // (a named refusal, nobody signed in any more, a
                        // wall): nothing this retry can use, and the
                        // original failure is exactly the right one to
                        // stand.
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

/// One contact of a leg, whichever `Auth` it carries: extracted so a leg
/// can be tried again unchanged with a renewed credential (R2) without
/// building a second copy of the throttle, the used-credential cell and
/// the ssh refusal cell around it.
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
    // Whatever an earlier contact on this thread left in the two cells
    // is not this leg's. The credential cell is taken below, inside the
    // contact; the ssh refusal cell is taken HERE, because `clone` and
    // every verb that contacts outside a plan set it too and nothing
    // there clears it, and because a leg the throttle holds back never
    // enters the closure at all. A refusal that is not this leg's would
    // send the next operation to the twin and write a 24 hour
    // `ssh-failed` row for a host whose ssh credential was never refused.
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
    // Read before the next leg (or the retry) runs: one contact's
    // refusal must never be read as the next one's.
    let ssh_auth_failed = super::resolver::took_ssh_auth_failure();
    (outcome, ssh_auth_failed, used.get())
}

/// A leg that carried a forge token is a signed in host, whether or not
/// the forge asked for it: a public repository answers the first
/// request without a challenge, so the callback never ran and `run` has
/// just written down "nothing was presented". Left standing, that note
/// put the host into the no anonymous polling lane (once every
/// fifteen minutes, "Nobody is signed in for github.com") with the token
/// right there, until the next push presented it and cleared the note
/// (JOY-02AC-C3, Horst on Windows 2026-09-19, a public repository behind
/// an ssh remote whose key libgit2 could not use).
fn note_token_leg_in_hand(plan: &Plan, leg: &Leg) {
    if leg.credential.is_token() {
        super::contact::note_credential_in_hand(&plan.host, super::contact::transport_of(&leg.url));
    }
}

/// Whether this plan has any credential to present at all: every leg is
/// the configured ssh remote, and the machine holds no ssh credential
/// for the host (the probe rule).
fn nothing_to_present(plan: &Plan) -> bool {
    !plan.probe.usable()
        && plan.legs.iter().all(|leg| {
            leg.way == Way::Configured
                && leg.transport == super::contact::Transport::Ssh
                && !leg.credential.is_token()
        })
}

/// Whether the next leg may be tried after this one failed.
///
/// Each way has exactly one refusal it may be followed for, and the
/// reason is the same on both sides: the leg presented a credential and
/// that credential was refused, so the other transport's credential is
/// worth one contact. Everything else is a verdict the forge or the
/// network already gave about THIS operation.
///
/// - An ssh contact is followed by the twin for the authentication class
///   failure rule 3b and for nothing else. A DNS fault, a
///   timeout, a refused host key or a proxy that wants a login of its
///   own say nothing about the person's ssh credential.
/// - A twin contact is followed by the configured remote when the token
///   it carried was refused, which is `needs_sign_in` (`code == Auth` on
///   https, or status 401). Following any other verdict would
///   spend a second contact and then report the wrong cause, because
///   this loop returns the LAST leg's error: a 403 that means "your
///   organisation must approve Joy" would reach the person as an ssh
///   sign in prompt, a ref the forge rejected by name would be pushed a
///   second time, and a fault inside this checkout would be contacted
///   for twice.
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
    // "The shape that worked is remembered per host next to the
    // transport memory." It is a user name and never a secret.
    if let LegCredential::Token(token) = &leg.credential {
        memory.shape = Some(token_user(&plan.host, token.kind).to_string());
    }
    super::resolver::remember(&plan.host, memory);
}

/// Trigger (b): the ssh contact failed with an authentication
/// class failure, so the host is remembered as `ssh-failed` for the TTL
/// and the next operation starts at the twin.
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

/// The per-ref statuses one push came back with.
///
/// Without `push_update_reference` a push whose every ref was rejected
/// returns `Ok(())`: `git_push_finish` fails only when the pack could
/// not be unpacked (push.c:537-540), and the per-ref status is
/// delivered only through that callback (remote.c:3034-3038).
/// One ref's name and what the forge said about it: `None` is "taken".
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

    /// The operation's verdict: every rejection the forge named, in the
    /// forge's own words, on the detail line and nowhere else.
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
            // The forge answered, so this is not "offline" and
            // not a refusal of the login; a rejected ref is the row
            // `error` is written for.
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

/// The callbacks of one push: the two slots of [`Auth::callbacks`] plus
/// the per-ref status reader.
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

/// Point the branch's tracking ref at what was just pushed, after a
/// push that did not go over a NAMED remote.
///
/// `git_remote_upload` rebuilds the active refspecs from the remote's
/// CONFIGURED ones, not from the explicit push refspecs
/// (remote.c:2995-2997), so a push over `origin` writes
/// `refs/remotes/origin/<branch>` by itself and this does nothing. An
/// ANONYMOUS remote carries zero refspecs (remote.c:273-302), so
/// `git_remote_update_tips` writes nothing and the ahead and behind
/// counter would freeze at "1 ahead" for ever. The twin is one such
/// remote; the address joy dials when the person's ssh config renames
/// the host (`contact_remote`) is the other, and the libgit2 fact
/// behind both is the same one.
///
/// Force is not a special case: libgit2's own `git_push_update_tips`
/// creates the ref with force 1 and the message "update by push"
/// (push.c:200-212), and joy does the same.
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
        // Either the ref was rejected (the caller is failing already) or
        // the server advertised no `report-status`: unconfirmed, so no
        // tracking ref, and the next ls-remote establishes the truth.
        return;
    }
    let Ok(name) = tracking_ref_name(repo, branch) else {
        return;
    };
    if let Err(e) = repo.reference(&name, tip, true, "update by push") {
        tracing::debug!(error = %e, tracking = %name, "the tracking ref could not be written");
    }
}

/// The chat ref has no libgit2 tracking ref on either remote and needs
/// none; joy keeps its own (`refs/joy/chats-remote`), written by the
/// fetch side. After a push of the chat ref the engine sets it to the
/// pushed oid as well, so the union merge reconciles against what the
/// forge holds.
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

/// The source for a contact that has no repository yet: a clone, where
/// the URL the caller named IS the configured remote.
fn cred_source_for_url(url: &str) -> CredSource {
    let mut source = cred_source(None);
    source.configured = Some(url.to_string());
    source
}

/// A fault of libgit2 on this machine's own data: the index, a ref, a
/// tree, a checkout. It reads exactly as it always did ("git: reference
/// not found"), but it is TYPED, so the contact boundary can tell
/// libgit2's words from joy's own plain sentences and keep them off the
/// surface when such a fault happens inside a contact (wording
/// rules).
fn err(e: git2::Error) -> anyhow::Error {
    super::contact::engine_fault("git", &e)
}

/// How much history a clone downloads. `0` is
/// libgit2's `GIT_FETCH_DEPTH_FULL`, the whole history, which is what
/// the CLI and the platform ask for; the desktop asks for `1`, the lean
/// shape: one snapshot of the default branch, with the full working tree
/// on disk, because neither sparse checkout nor partial clone exists in
/// libgit2 1.9.6.
///
/// Caveat that belongs to the number, not to its callers: the LOCAL
/// transport refuses any depth at all ("shallow fetch is not supported
/// by the local transport", transports/local.c:310), so a clone from a
/// path on this machine must stay at [`CLONE_DEPTH_FULL`].
pub const CLONE_DEPTH_FULL: i32 = 0;

/// How far a running clone has got, as libgit2 counts it ("a
/// progress callback (bytes and objects)").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CloneProgress {
    /// Bytes of the pack that have arrived.
    pub received_bytes: u64,
    /// Objects the forge has sent so far, and the number it announced.
    pub received_objects: u32,
    pub total_objects: u32,
    /// Objects the indexer has written; the tail of a download that is
    /// otherwise complete.
    pub indexed_objects: u32,
}

/// Clone a forge URL into `dest` using the account token.
///
/// `depth` is [`CLONE_DEPTH_FULL`] for the whole history and `1` for the
/// lean shape. `progress` is called while the pack arrives and
/// decides whether it goes on: returning `false` STOPS the transfer,
/// which is how a person's cancel reaches libgit2 instead of waiting for
/// the last byte of a download nobody wants any more. A stopped clone is
/// an error here, and the caller that asked for the stop knows it did.
pub fn clone(
    url: &str,
    auth: &Auth,
    dest: &Path,
    depth: i32,
    progress: &mut dyn FnMut(CloneProgress) -> bool,
) -> anyhow::Result<()> {
    // The clone runs on its own thread like every other contact (see
    // [`over_plan`]), and the person's progress callback stays where the
    // person is: every count crosses back to this thread and the
    // transfer waits for the answer, which is the order libgit2's own
    // callback has. That keeps this function's signature - a plain
    // `&mut dyn FnMut`, which a desktop closes over its window with -
    // and still bounds the contact.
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
                clone_raw(&url_owned, &auth_owned, &dest_owned, depth, &mut |count| {
                    super::bound::heartbeat();
                    // A caller that has gone away is a stop.
                    say.say(count).unwrap_or(false)
                })
            },
        )
    });
    bounded.unwrap_or_else(|| Err(nobody_answered(&host, "clone")))
}

/// A clone of the whole history with nobody watching it, for the tests of
/// this crate that clone from a path: the local transport refuses any
/// depth at all, and a test repository on disk has no progress worth
/// counting. The depth and the callback are exercised where they can be,
/// against a server in process (tests/end-to-end/rust/network/clone_depth_and_progress.rs).
#[cfg(test)]
fn clone_full(url: &str, auth: &Auth, dest: &Path) -> anyhow::Result<()> {
    clone(url, auth, dest, CLONE_DEPTH_FULL, &mut |_| true)
}

fn clone_raw(
    url: &str,
    auth: &Auth,
    dest: &Path,
    depth: i32,
    progress: &mut dyn FnMut(CloneProgress) -> bool,
) -> anyhow::Result<()> {
    guard_transport(Some(url))?;
    std::fs::create_dir_all(dest.parent().expect("checkout dir has a parent"))?;
    // Before anything that reads git config, the proxy decision
    // included: a clone is the one verb that reaches libgit2 without
    // going through `open`, and `options_for` opens the default config
    // (JOY-028D-46, the invariant above `git_config_environment`).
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
        .clone(dialled.as_deref().unwrap_or(url), dest)
        .map_err(|e| contact_failed(url, super::contact::ContactDirection::Fetch, e))?;
    if dialled.is_some() {
        // The new checkout keeps the remote the caller named, not the
        // address joy dialled it at: the alias is the person's, the
        // rewrite belongs to one contact.
        cloned.remote_set_url("origin", url).map_err(err)?;
    }
    drop(cloned);
    // the clone machinery runs libgit2's update_tips once; nothing here
    // ever reads FETCH_HEAD, so the checkout starts without one
    std::fs::remove_file(dest.join(".git/FETCH_HEAD")).ok();
    Ok(())
}

/// Fetch the current branch and fast-forward to the remote state. Diverged
/// histories are an error (manual merge; the YAML merge driver stays the
/// known follow-up).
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
        // divergence is the NORMAL case under write-behind sync (ADR
        // JAPP-00D8) — callers branch on it; only real failures are errors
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

/// The remote-tracking ref for `branch`: the branch's configured
/// upstream when it has one, else `refs/remotes/<remote>/<branch>` for
/// the resolved remote ([`origin_or_first`]) — never a hardwired
/// "origin", because a hand-wired repo may call its remote differently.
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

/// The one low-level fetch: download the objects for `src` and point
/// `dst` at the advertised tip OURSELVES. libgit2's own update_tips is
/// never run, because it truncates FETCH_HEAD unconditionally (the
/// UPDATE_FETCHHEAD flag only guards the writing of entries, see
/// libgit2 remote.c truncate_fetch_head) — and that bare truncation is
/// the whole torn-FETCH_HEAD class (JP-00DB-61, JAPP-0198-EA).
/// `Ok(None)` when the forge does not advertise `src`.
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
    // ONE connection for the advertisement AND the download: the
    // RemoteConnection disconnects on drop, and joy used to drop it
    // before `remote.download`, so git_remote_download reconnected and
    // paid the 401 challenge a second time. Downloading through
    // `connection.remote()` while the connection is alive removes one
    // handshake and one challenge per fetch, which is two HTTP requests
    // of the host's budget.
    let mut connection = remote
        .connect_auth(
            git2::Direction::Fetch,
            Some(auth.callbacks_as(kind, cred_source(Some(repo)))),
            Some(proxy.options()),
        )
        .map_err(|e| contact_failed(&url, super::contact::ContactDirection::Fetch, e))?;
    // an empty advertisement (freshly created forge) is a plain
    // empty list since git2 0.21, and an honest "nothing there"
    let advertised = connection
        .list()
        // the advertisement is a forge contact like any other: its
        // failure is read by the classifier, never copied raw onto a
        // surface (wording rules)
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

/// The NETWORK half of a pull: fetch the working branch into its
/// remote-tracking ref. FETCH_HEAD is not touched (see [`download_ref`]).
/// Touches no working tree and no local branch. Every caller of git work
/// on a shared checkout holds that checkout's gate (JP-00DB-61: one git
/// process per checkout).
///
/// A branch that is gone from the forge (renamed or deleted) is said out
/// loud instead of surfacing as a phantom state.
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

/// The LOCAL half of a pull: fast-forward the working branch onto its
/// remote-tracking ref, which [`fetch_branch`] just updated. Fast, no
/// network; the caller holds the project gate.
/// The branch and more refs in ONE contact (JP-0169-C8): one connection,
/// one advertisement, one download carrying every refspec. The branch
/// lands in its tracking ref as [`fetch_branch`] puts it there; every
/// pair of `extra` (`src` on the forge, `dst` here) lands the way
/// [`fetch_ref`] lands it, and a ref the forge has not got takes its
/// stale `dst` away. The platform's fetch lane fetched the branch and
/// the chats ref in two contacts, and each paid the forge queue its
/// turn; now it is one turn.
///
/// Returns, per pair of `extra`, the tip the forge advertised, or None
/// when it has no such ref.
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

/// The checked-out branch as the forge names it and the ref its fetch
/// lands in here: (`refs/heads/<branch>`, the tracking ref). What a
/// caller needs to ask the forge about the branch in an `ls-remote` and
/// to compare the answer with what it already has (JP-0169-C8).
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

/// The ONE way a branch moves to a commit (VCS1-01): working tree first,
/// ref second, so a checkout that fails leaves the branch where it was
/// (the lesson of [`checkout_branch`], JAPP-0097). The tree is checked
/// out against the tree HEAD still stands on, so in [`CheckoutMode::Safe`]
/// only the paths the move changes are written and a locally modified
/// one among them ends in [`LocalChangesInTheWay`]. `refname` is the
/// branch ref HEAD follows, or `HEAD` for a detached head.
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

/// Fast-forward the branch to its tracking ref in a PERSON's repository:
/// only the paths the move changes are written, and a local change in the
/// way ends in [`LocalChangesInTheWay`] with nothing touched (VCS1-01).
/// For the app and the CLI; a checkout joy owns calls
/// [`ff_from_tracking_owned`].
pub fn ff_from_tracking(repo_dir: &Path) -> anyhow::Result<()> {
    ff_from_tracking_in(repo_dir, CheckoutMode::Safe)
}

/// [`ff_from_tracking`] for a checkout that belongs to joy (the server's
/// checkout, a platform-owned worktree): the working tree is made equal
/// to the target and every hand change is discarded, because nobody can
/// resolve a dirty file there and the checkout heals itself. Never call
/// it on a person's repository.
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

/// The tree a commit of `scope` carries (JP-017A-0C, JOY-02DC-DA): HEAD's
/// tree with the index's entries under `scope` laid over it, and nothing
/// else of the index. A server checkout never initialises its
/// submodules, and a fast-forward leaves their index entries where the
/// clone put them, so a tree written from the whole index turned every
/// submodule pointer back to the clone's. A path is in scope when it is
/// a scope entry or lies below one.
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

/// Push the current branch back to the forge.
/// Ask the forge whether it would let us WRITE, without writing anything
/// (operator 2026-07-27).
///
/// A public repository can be read by anyone and written by nobody without
/// credentials, so a project can look perfectly healthy until the first
/// push — which may be hours later, in the middle of something. The push
/// side of the protocol answers this question during its handshake: the
/// connection authenticates and the server advertises its refs, and no
/// object and no ref is sent. A refusal here is exactly the refusal a real
/// push would meet.
pub fn probe_write_access(repo_dir: &Path, auth: &Auth) -> anyhow::Result<()> {
    let span = tracing::info_span!("git.probe_write", repo = %repo_dir.display());
    let _s = span.enter();
    // The probe runs on THE TRANSPORT THAT CARRIES THE CREDENTIAL for
    // this operation, which is the first leg of the plan: where
    // the push would go over the twin, the probe goes over the twin.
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
            // Read before the push and never a precondition of it: a
            // push libgit2 refuses keeps refusing in libgit2's own
            // words, and a tracking ref is only written for a tip
            // there really is.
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

// ---- generic ref plumbing (chats and other side refs) ------------------
//
// The chat SEMANTICS (adopt / fast-forward / message-union merge) live in
// joy-chat-store; these are the raw verbs it composes. They never write
// FETCH_HEAD either.

/// Fetch one ref into a local destination ref. `Ok(false)` when the
/// forge does not have the source ref (first-ever sync, or the ref was
/// removed) — the stale destination is deleted then, so reconciles run
/// against nothing rather than a stale state.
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

// ---- the ONE per-checkout gate (JP-00DB-61) ----------------------------

/// Gates keyed by canonical checkout path. Lazy, never dropped: a gate
/// is a few bytes and a process touches a handful of checkouts.
static CHECKOUT_GATES: std::sync::Mutex<
    Option<std::collections::HashMap<PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>,
> = std::sync::Mutex::new(None);

/// THE per-checkout gate (JP-00DB-61): one git actor per checkout,
/// whoever the actor is. Every path that MOVES refs on a checkout —
/// commits, syncs, polls — takes this gate first; reads stay lock-free.
/// It lives in the engine so no host grows a private twin again (the
/// desktop did on 2026-08-27, and a command's answer lost the race
/// against a poll). Per process; cross-process safety is git's own
/// ref locking plus the store's compare-and-swap.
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

/// The oid the forge holds for `refname`, without fetching anything
/// (JP-008B-24: polls compare hashes and fetch only on a change). `None`
/// when the forge does not have the ref. Callers hold a registered
/// project, so the remote always advertises at least its working branch
/// (a fully ref-less remote trips a git2 empty-list edge).
///
/// A caller that wants two refs asks [`ls_remote_refs`] for both at
/// once: the advertisement it reads carries every ref anyway.
pub fn ls_remote_ref(
    repo_dir: &Path,
    auth: &Auth,
    refname: &str,
) -> anyhow::Result<Option<String>> {
    Ok(ls_remote_refs(repo_dir, auth, &[refname])?.remove(refname))
}

/// The oids the forge holds for SEVERAL refs, from one advertisement.
/// `connection.list()` downloads the forge's whole ref list, so
/// asking for a second ref costs nothing on top; asking twice costs a
/// second connection and, on a private https remote, a second 401
/// challenge. One poll tick that watches two refs therefore makes one
/// contact. Refs the forge does not have are absent from the map.
pub fn ls_remote_refs(
    repo_dir: &Path,
    auth: &Auth,
    refnames: &[&str],
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    ls_remote_refs_over(repo_dir, auth, refnames, false)
}

/// [`ls_remote_ref`] as a POLL: a contact no person asked for, made by
/// a loop that watches the forge. A poll is the one contact the no
/// anonymous polling rule holds back, so a public https remote
/// nobody is signed in for is asked at most once every fifteen minutes
/// per host and the refusal says why. Every other caller asks
/// [`ls_remote_ref`].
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

/// Pull with a REAL merge (ADR JAPP-00D8): fetch, fast-forward when
/// possible, otherwise three-way-merge the histories. Conflicting
/// `.joy/*.yaml` files merge through joy-core's YAML engine (the same
/// logic as the git merge driver); a conflict in any other file is not
/// resolved but ends the merge with [`UnresolvedConflicts`], and a local
/// change the merge would overwrite with [`LocalChangesInTheWay`].
/// Divergence is the NORMAL case under write-behind, not an
/// error. The merge commit carries the acting member (JP-00DE-11): the
/// write that made the checkout dirty is whose work this merge finishes.
pub fn pull_merge(
    repo_dir: &Path,
    auth: &Auth,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<()> {
    // the shared fetch half: honest about a vanished branch, and it
    // never touches FETCH_HEAD (JP-00DB-61)
    fetch_branch(repo_dir, auth)?;
    merge_from_tracking(repo_dir, author_name, author_email)
}

/// [`pull_merge`] for a checkout that belongs to joy: a local change in
/// the way is discarded instead of stopping the merge (see
/// [`ff_from_tracking_owned`]). A conflict outside joy's own files takes
/// the forge side. Never call it on a person's repository.
pub fn pull_merge_owned(
    repo_dir: &Path,
    auth: &Auth,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<()> {
    fetch_branch(repo_dir, auth)?;
    merge_from_tracking_owned(repo_dir, author_name, author_email)
}

/// The local half of [`pull_merge`]: bring the branch up to its
/// tracking ref as [`fetch_branch`] left it, a fast-forward where it
/// can and a yaml-aware three-way merge where it must. No forge is
/// contacted, so a caller that keeps its checkout under a gate holds
/// the gate for this half alone and lets the round trip run outside
/// (JP-0169-C8).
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
    // three-way merge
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
    /// The CI merge: any such conflict ends in [`UnresolvedConflicts`].
    Ci,
}

fn side_bytes(repo: &git2::Repository, entry: &Option<git2::IndexEntry>) -> Vec<u8> {
    entry
        .as_ref()
        .and_then(|e| repo.find_blob(e.id).ok())
        .map(|b| b.content().to_vec())
        .unwrap_or_default()
}

/// Resolve the conflicts of a merged `index` in place by joy's own rules
/// and return the paths it resolved ([`resolve_joy_conflict`]: a joy
/// YAML file through the YAML engine, a log united, ciphertext newer side
/// wins). The ONE rule set of every merge path ([`merge_from_tracking`],
/// [`land_branch_yaml`], [`merge_resolving_joy`]). A file outside joy's
/// own is a real disagreement and belongs to a person: any such
/// conflict ends in [`UnresolvedConflicts`] listing every path, and the
/// caller has written nothing yet (VCS1-02).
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

// ---- repo lifecycle (seeding, harnesses, volume facts) ------------------

/// Initialize a bare repository on `branch` (a local stand-in forge for
/// harnesses).
pub fn init_bare(dir: &Path, branch: &str) -> anyhow::Result<()> {
    git_environment();
    let repo = git2::Repository::init_bare(dir).map_err(err)?;
    repo.set_head(&format!("refs/heads/{branch}"))
        .map_err(err)?;
    Ok(())
}

/// Initialize a plain repository on `branch`.
pub fn init_repo(dir: &Path, branch: &str) -> anyhow::Result<()> {
    git_environment();
    let repo = git2::Repository::init(dir).map_err(err)?;
    repo.set_head(&format!("refs/heads/{branch}"))
        .map_err(err)?;
    Ok(())
}

// ---- working-copy verbs of joy init (JOY-0288-72) ------------------------
//
// joy init used to reach these through the git binary, which a host
// without one (the platform) cannot run. They answer the way the git
// commands they replace did, for every caller of the Vcs trait.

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

/// The person's `user.email`, answered like `git config user.email` in
/// the current directory: the repository's config when it runs inside
/// one (local over global over system), else the global and system files.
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

/// `user.name` and `user.email` as `dir`'s merged config answers them
/// (local over global over system), each `None` when it is unset or
/// empty.
///
/// Unlike [`repo_identity`] this asks for neither of the two: libgit2's
/// `Repository::signature` refuses to answer at all when `user.email` is
/// missing, which would take the display NAME with it. The rule uses the name
/// on its own, as a prefill, so the two values are read separately.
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

/// Several values of the repository's own config file with ONE open of
/// the repository, in the order of `keys`; `None` when `dir` is in no
/// working tree. An open costs some three dozen file accesses, so a
/// path that every joy invocation takes asks its questions together
/// (JOY-02BA-45).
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

/// The remote joy contacts for this checkout: `origin` when it is
/// configured, otherwise the first one git2 lists.
///
/// This is [`origin_or_first`]'s rule by name, so a caller that asks
/// which remote it is talking to and the engine that talks to it name
/// the same one. The git process this replaced answered `git remote`
/// and took the first line, which is alphabetical order: in a checkout
/// with a `backup` remote beside `origin` the two disagreed, and the
/// person was told about a host joy never contacted.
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

/// Stage `paths` (relative to `dir`) the way `git add` does: new and
/// changed files go in, deleted ones come out, untracked ignored ones stay
/// out.
///
/// A file is staged by its own path and costs nothing but that path.
/// `git_index_add_all` and `git_index_update_all` compare the WHOLE
/// index with the WHOLE working tree before they look at the pathspec
/// (index.c, `index_apply_to_wd_diff`), so naming one file to them cost
/// two walks of the checkout, and a joy write stages at least two files
/// (JOY-02B9-B0). Only a directory still goes that way, because staging
/// one means finding what changed beneath it.
pub fn stage_paths(dir: &Path, paths: &[&str]) -> anyhow::Result<()> {
    let repo = open(dir).map_err(err)?;
    stage_in(&repo, dir, paths, Ignored::KeepsUntrackedOut).map(|_| ())
}

/// [`stage_paths`] for joy's own writes: a path a `.gitignore` rule
/// matches is left out, tracked or not, and the paths that were staged
/// come back. This is `is_ignored` and `stage_paths` over one open of
/// the repository, where asking the two one after the other opened it
/// twice for every file joy wrote (JOY-02BA-45).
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

/// Stage every change in the working tree, as `git add -A` does: new and
/// changed files go in, deleted ones come out, ignored ones are left
/// alone. The pathspec is the whole tree, so it does not matter where
/// inside the checkout `dir` sits.
///
/// Callers in a PERSON's checkout should prefer [`stage_paths`]: this
/// one sweeps whatever else the person had lying around into the index.
/// It stays for the checkouts joy owns.
///
/// A path an external content filter governs is refused by name and
/// nothing is written: this is the verb that turns a file into a blob,
/// and libgit2 runs no filter program, so staging a changed
/// `filter=lfs` asset here puts the file's own bytes where the pointer
/// belongs. The refusal happens before the index is written, so
/// the checkout is left exactly as it was.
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

/// The staging callback of the sweeping verbs: skip a path an external
/// content filter governs and remember it for [`refuse_filtered_paths`].
///
/// libgit2 calls this only for paths that really differ from the index
/// (`git_index_add_all` walks the index to worktree diff, index.c:3599),
/// so a filtered asset nobody touched costs nothing and an unchanged
/// pointer git wrote stays exactly as git wrote it.
fn skip_filtered<'a>(
    repo: &'a git2::Repository,
    filtered: &'a std::cell::RefCell<Vec<String>>,
) -> impl FnMut(&Path, &[u8]) -> i32 + 'a {
    move |path: &Path, _spec: &[u8]| -> i32 {
        // A path that is GONE from the working tree is a deletion, and
        // a deletion writes no content: there is no blob a filter could
        // have rewritten, so removing the entry is exactly what
        // `git add -A` does and joy lets it through. Asked with
        // `symlink_metadata`, so a dangling symlink counts as present
        // rather than as a deletion.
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

/// Every local tag whose name starts with `v` or `V`, newest first:
/// `git tag --list --sort=-v:refname` without a git process.
///
/// The order is git's version order and not a string sort, so `v1.10.0`
/// comes before `v1.9.0`. A name that carries no numbers at all keeps
/// its place among its equals by name, descending, which is what git's
/// version sort falls back to.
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

/// The newest `v*` tag REACHABLE from HEAD:
/// `git describe --tags --abbrev=0 --match 'v*'`.
///
/// Not the same question as [`latest_version_tag`], which takes the
/// newest tag in the repository whether HEAD can see it or not. A
/// release branch that has not merged the newest tag needs this one.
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

/// Whether the index tracks `path`, a file or a directory:
/// `git ls-files --error-unmatch -- <path>`.
///
/// The match is literal, the way every other path rule in this file
/// matches (`commit_index_paths`): the entry itself, or an entry under
/// it when `path` names a directory. joy's own paths are literal
/// (`AGENTS.md`, `.vibe/`, `.joy/capabilities/`), never globs, and a
/// libgit2 pathspec would answer a different question for a name that
/// happens to carry a glob character.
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

/// The files the index tracks under `dir`, relative to it, sorted:
/// `git ls-files` asked in `dir`. For a host that lets a person pick a
/// file of the project (the documents a project names); joy's own
/// bookkeeping under `.joy/` is not among them.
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

/// The index entries `spec` covers, as repository relative paths: the
/// entry that IS the path, plus everything below it when the path names
/// a directory. A trailing slash is part of how joy writes a directory
/// and is not part of the entry name.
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

/// Drop `path` from the index AND from the working tree:
/// `git rm -r --ignore-unmatch -- <path>`.
///
/// The file goes whether or not the index tracked it, which is what the
/// one caller (joy's own legacy artefact cleanup) means and what it had
/// to write a second `remove_dir_all` for around the git process.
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

/// The paths the index adds, changes or renames against HEAD:
/// `git diff --cached --name-only --diff-filter=ACMR`, repository
/// relative and in the order the diff reports them.
///
/// A repository with no commit yet compares against the empty tree, so
/// the first commit's staged files are named like any other.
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

/// Commit exactly what the index holds, as `author`: joy init stages the
/// files it wrote, and a host commits them without guessing which.
///
/// It commits the WHOLE index, so it belongs to a host that staged what
/// it wanted and to no other. A path an external content filter governs
/// is refused by name here as well, wherever its index entry came from:
/// the rule is absolute for a person's checkout ("joy never commits
/// such a path"), and this verb is the one the desktop's release record
/// still reaches. That also refuses a pointer git's own filter wrote
/// correctly, and that is the safe direction on purpose: joy cannot
/// tell the two entries apart, and the sentence it prints ("commit them
/// with git") is the right instruction for both.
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

/// The commit joy writes for itself after a command
/// (`auto_git_post_command`), scoped to the paths joy wrote.
///
/// The tree is the parent's tree with the entries under `pathspecs`
/// replaced by what the index holds there, so nothing else in the index
/// reaches the commit: a person's half finished `git add -p` is neither
/// swept into a "joy: ..." commit nor able to hide joy's own change
/// behind a whole tree comparison. After the git2 only move there is no
/// pre-commit hook left to stand in the way, which is why the rule lives
/// in the commit path itself.
///
/// `Ok(None)` when that scoped tree is the parent's: the "nothing to
/// commit" the git binary used to answer.
///
/// A pathspec is a literal path relative to the repository root, and it
/// covers everything below it when it names a directory. joy's own paths
/// are literal (`.joy`, `SECURITY.md`, a version file a release bumped),
/// never globs.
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

/// Configure a named remote.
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

/// Stage EVERYTHING and commit it (seeding and harness use; product
/// writes go through [`commit_joy`] / [`commit_all`], which respect the
/// `.joy` boundary).
///
/// Only for a checkout joy OWNS: in a person's checkout this
/// sweeps up whatever they had lying around, and there is no pre-commit
/// hook left to stand in the way of that. A path an external content
/// filter governs is refused by name rather than written wrong, because
/// libgit2 runs no filter program.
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

/// Whether ANY path (untracked included) differs from HEAD — the volume
/// GC's conservative dirt check. Unreadable answers dirty: never delete
/// on doubt.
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

// ---- checkout observation (status surfaces) ----------------------------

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

/// The dirty `.joy/` paths WITH their status flags — the change
/// fingerprint the app's debounce uses (a status change without a path
/// change must still arm it).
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

/// Every path of a checkout that differs from HEAD, untracked included
/// and ignored left out, with what the file holds at this moment
/// (`gone` for a path that is no file any more).
///
/// Two pictures taken around a write say which paths that write changed,
/// whatever else lay changed in the checkout before (JOY-02CF-EE): a path
/// the second one shows for the first time, or shows holding something
/// else. Staging alone changes nothing here, so a file joy merely added
/// to the index is not taken for one it wrote. A repository that cannot
/// be read gives an empty picture.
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

/// The commit signature of the acting member: the ONE place that decides what git2 stamps on
/// a commit joy writes.
///
/// `project` is the project the commit lands in, and it is what decides
/// the rule, never the shape of `member`: the caller may hand this an
/// address (every auth and crypt path may still hold one),
/// and in an anonymous project that address is resolved to its opaque id
/// before anything is signed. Deciding by shape would have signed the
/// address that was handed in, which is exactly what ADR-042 forbids.
///
/// * Open mode: the e-mail is the member id (the member's address) and
///   the name is `config_name` when the caller established that git
///   config maps to THIS member, else the member id. joy never signs with
///   a name it cannot attribute.
/// * Anonymous mode (ADR-042): the opaque `m-<id>` in BOTH fields, never
///   the address and never a person's name, so a git2 commit cannot undo
///   the privacy mode. An address the project cannot map to a member is
///   refused rather than signed with: in an anonymous project there is no
///   safe way to write it down.
/// * Both fields are guaranteed non-empty, because `git_signature_new`
///   refuses an empty name or e-mail; when no member is known at all the
///   caller gets the typed error instead of a commit signed by nobody.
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

/// The ONE way joy builds a `git2::Signature`: every commit, tag
/// and merge joy writes goes through here, so the rule cannot be true in
/// one function and false in the next.
///
/// It applies [`member_signature`] to what the caller carries, against
/// the project in `repo_dir`, which guarantees the three things libgit2
/// and ADR-042 need: both strings are non-empty (`git_signature_new`
/// refuses an empty name or e-mail, signature.c:68-99), an anonymous
/// project signs with the opaque member id whether the caller carried the
/// id or the address, and a caller with no member at all gets the typed
/// `UnknownActingMember` instead of libgit2's "failed to parse signature".
fn signature_now(
    repo_dir: &Path,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<git2::Signature<'static>> {
    let project = crate::store::load_project(repo_dir).ok();
    let (name, email) = member_signature(project.as_ref(), author_email, Some(author_name))?;
    git2::Signature::now(&name, &email).map_err(err)
}

/// PREFILL ONLY: the identity the repository's git config carries.
/// It is a suggestion for a mask, never the identity of a commit and
/// never a member key on its own. Demoted from "what the CLI commits
/// as": a Joy commit is signed for the acting member, which joy resolves
/// through `joy_core::identity`, and a project may have no git config at
/// all.
///
/// No joy command calls this any more. `commit_signature` used to take
/// the display name from it and lost the name whenever `user.email` went
/// missing, because `Repository::signature` answers only when both are
/// set; it asks [`user_identity`] for the two values separately now.
/// This stays public for the desktop, whose two callers
/// The rule moves onto the acting member.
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

/// The forge's branch names as the clone knows them: the remote-tracking
/// refs without HEAD (JP-0126-72). The list a member chooses a branch
/// from; local-only branches (a job's working branches) are not on it.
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

/// The URL of the remote joy actually contacts: `origin`, or the
/// first configured one ([`origin_or_first`]). Forge detection lives
/// with the caller.
///
/// This used to read `remotes.get(0)` while every contact took
/// `origin`. In a checkout with more than one remote the
/// two disagreed, and with them the throttle key, the credential
/// shape, the transport memory and the ownership join key - all keyed
/// on a host joy was not talking to.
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

/// The author e-mail of the checkout's HEAD commit. The fallback merge
/// author for leftover dirt whose writer is no longer known (commits
/// found AHEAD after a restart): the merge finishes THAT member's
/// delivery, so it rides under the same name (JP-00DE-11).
pub fn head_author(repo_dir: &Path) -> Option<String> {
    let repo = open(repo_dir).ok()?;
    let head = repo.head().ok()?.peel_to_commit().ok()?;
    let email = head.author().email().ok().map(|e| e.to_string());
    email
}

/// The commit time of the checkout's HEAD, in seconds since the epoch:
/// when the project last changed, for the platform's project list
/// (JP-0184-A6, JOY-02E3-09).
pub fn head_time(repo_dir: &Path) -> Option<i64> {
    let repo = open(repo_dir).ok()?;
    let head = repo.head().ok()?.peel_to_commit().ok()?;
    let seconds = head.time().seconds();
    Some(seconds)
}

/// Local commits not on the remote-tracking branch and vice versa, as of
/// the last fetch (the sync button's honest counters).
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

/// Stage the given pathspecs (relative to the repo root) and commit them
/// as the acting account; returns the commit id, or None when nothing
/// under the pathspecs changed. Unlike [`commit_joy`] this stages
/// arbitrary paths: `joy release bump` patches version files OUTSIDE
/// `.joy/`, and a shared server checkout must never stay dirty.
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

/// Create an annotated tag on HEAD (the release record's tag), replacing
/// an existing tag of the same name (re-record after a failed publish).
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

/// Push one tag to the forge (joy release publish's tag push).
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

/// Push every local tag to the forge, which is what `git push --tags`
/// did: one refspec, one connection, whatever the tags are called.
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

/// The newest local `v*` version tag by semver order, or None (no tags,
/// or not a git repo). The git2 counterpart of the CLI's shelled
/// `latest_version_tag` — headless callers stay on the one git engine
/// (JP-0034).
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
    // Branch off the current HEAD commit.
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

/// Stage every change in the worktree EXCEPT `.joy/` and commit as the AI
/// member. Returns None when that leaves nothing to commit. Unlike
/// `commit_joy` this commits code, and it is the fallback for work an agent
/// left uncommitted — item state never rides a job branch (JP-006D-28), so
/// `.joy` paths are excluded from staging (and any `.joy` change the agent
/// staged itself is unstaged first).
///
/// Only for a checkout joy OWNS, which for this verb is the platform's
/// job worktree. A path an external content filter governs is
/// left OUT of the commit and named in the log, rather than refused:
/// libgit2 runs no filter program, so committing a `filter=lfs` path
/// here would store the file where the pointer belongs and nobody would
/// notice until the next clone, but this worktree has no person at it.
/// `refuse_filtered_paths`' advice ("commit them with git, or take them
/// out of this working tree") is advice for somebody who can act, and
/// aborting the whole job commit for one such path would throw away
/// every other path the agent wrote in that job. the absolute
/// refusal is written for a person's checkout, and [`commit_everything`]
/// and [`commit_index`] keep it.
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
    // Skipped and said, not refused: see this function's own doc. The
    // job's log is where a platform host says such a thing, and the
    // rest of the agent's work still lands.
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

/// Push the worktree's branch to the forge with the account token.
pub fn push_branch(worktree_dir: &Path, auth: &Auth) -> anyhow::Result<()> {
    push(worktree_dir, auth)
}

/// Remove a linked worktree and its registration in the checkout.
pub fn prune_worktree(repo_dir: &Path, worktree_name: &str, worktree_path: &Path) {
    std::fs::remove_dir_all(worktree_path).ok();
    if let Ok(repo) = open(repo_dir) {
        if let Ok(wt) = repo.find_worktree(worktree_name) {
            // best effort by contract — a stale registration only blocks
            // the next create_worktree, but the cause belongs in the log
            if let Err(e) = wt.prune(Some(git2::WorktreePruneOptions::new().valid(true))) {
                tracing::warn!(worktree = %worktree_name, error = %e.message(),
                    "worktree registration prune failed");
            }
        }
    }
}

// ---- job sandbox: the joywork checkout (JP-006D-28) ---------------------
//
// jobs/<job-id>/joywork is the agent's item-state surface: a git2 worktree
// of the project checkout at MAIN's tip. refs/heads/main is already checked
// out in the platform checkout and a branch cannot be checked out twice, so
// the joywork worktree sits on a per-job LOCAL branch
// `joy/jobwork/<job-id>` forked at main's tip (never pushed). After the run
// the platform commits joywork's `.joy` changes on that branch and lands
// them on main via [`land_branch_yaml`].

/// The local (never pushed) branch carrying a job's joywork checkout.
pub fn jobwork_branch(job_id: &str) -> String {
    format!("joy/jobwork/{job_id}")
}

fn jobwork_worktree_name(job_id: &str) -> String {
    format!("jobwork-{job_id}")
}

/// Create the joywork worktree for a job: fork `joy/jobwork/<job-id>` at
/// the checkout's current HEAD (main's tip) and check it out at
/// `joywork_path`. A stale registration or branch from a crashed run is
/// replaced.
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

/// Which branch every linked worktree of the clone has checked out
/// (JP-0126-72): (worktree name, branch). A worktree on a detached HEAD
/// or one that cannot be opened is left out.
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

/// A READ-ONLY view of `branch` in its own worktree (JP-0126-72): git
/// keeps a branch in one worktree, and a job holds its branch in its
/// own, so a member who wants to read that branch gets a worktree with a
/// DETACHED head standing at the branch's tip: no branch of its own,
/// nothing to push, nothing to list. Calling again moves the head to the
/// tip the branch has now. A view of an earlier make that stood on a
/// mirror branch is detached here and the mirror dropped.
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

/// The commit id a local branch points at.
pub fn branch_tip(repo_dir: &Path, branch: &str) -> anyhow::Result<String> {
    let repo = open(repo_dir).map_err(err)?;
    Ok(repo
        .refname_to_id(&format!("refs/heads/{branch}"))
        .map_err(err)?
        .to_string())
}

/// Validate a job branch's own commits (fork-point..HEAD of the worktree):
/// returns the first commit whose diff against its first parent touches a
/// path under `.joy/`, as `(commit-description, path)`. Item state never
/// rides a job branch — the agent's `.joy` writes belong in the joywork
/// checkout (JP-006D-28). `None` means the branch is clean.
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

/// The first path under `.joy/` in the diff of `branch` against its merge
/// base with HEAD (main) — AcceptJob's second line of defense, which also
/// catches direct commits pushed to the branch on the forge.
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

/// Land a jobwork branch's `.joy` commit(s) onto the current branch (main)
/// of the checkout: fast-forward when main has not moved since the fork,
/// otherwise a three-way merge whose conflicting `.joy/*.yaml` files
/// resolve through joy-core's YAML engine (same policy as [`pull_merge`]).
/// Does NOT push — the caller lands this in the same gate-locked phase as
/// the attempt write and pushes main once.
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
/// checks: fetch `refs/heads/<branch>` and point the local ref at the
/// remote tip (the forge is the source of truth — this is how direct
/// commits pushed to the branch become visible to the `.joy` freeze and
/// the merge). Errors (offline, unborn remote ref) leave the local state.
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

/// Whether this checkout can resolve `rev` (a branch, a remote branch
/// or any other revision name).
pub fn rev_exists(repo_dir: &Path, rev: &str) -> bool {
    let Ok(repo) = open(repo_dir) else {
        return false;
    };
    let found = repo.revparse_single(rev).is_ok();
    found
}

/// What one CI merge did (JOY-02AC-53).
#[derive(Debug)]
pub struct JoyMerge {
    /// False when the target was already contained: nothing to do.
    pub merged: bool,
    /// The merge commit, when one was written.
    pub commit: Option<String>,
    /// Joy files this merge resolved by Joy's own rules.
    pub resolved: Vec<String>,
}

/// Merge `theirs` into HEAD and resolve the Joy files ourselves
/// (JOY-02AC-53).
///
/// A forge merges with plain git and libgit2 runs no external merge
/// driver, so neither of them applies the rules `.gitattributes` names.
/// This is the same merge, with those rules applied in process: a Joy
/// YAML file goes through [`crate::merge::merge_yaml_doc`], a Joy log
/// unions both sides, an encrypted blob takes the newer side. Anything
/// else stays a conflict and is reported by path, because a real
/// disagreement belongs to a person.
pub fn merge_resolving_joy(
    repo_dir: &Path,
    theirs: &str,
    message: &str,
    author_name: &str,
    author_email: &str,
) -> anyhow::Result<JoyMerge> {
    let repo = open(repo_dir).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let head = repo.head()?.peel_to_commit()?;
    let their = repo
        .revparse_single(theirs)
        .map_err(|e| anyhow::anyhow!("{theirs}: {}", e.message()))?
        .peel_to_commit()
        .map_err(|e| anyhow::anyhow!("{theirs} is no commit: {}", e.message()))?;

    if repo.graph_descendant_of(head.id(), their.id())? || head.id() == their.id() {
        return Ok(JoyMerge {
            merged: false,
            commit: None,
            resolved: Vec::new(),
        });
    }

    let mut index = repo.merge_commits(&head, &their, None)?;
    let mut resolved = resolve_joy_conflicts(&repo, &mut index, &head, &their, ConflictPolicy::Ci)?;

    let tree = repo.find_tree(index.write_tree_to(&repo)?)?;
    // A machine's merge commit, not an item action: it carries no member
    // key, because the CI runner is nobody in the project and answering
    // "who are you" is not its job (JOY-02AC-53).
    let sig = git2::Signature::now(author_name, author_email).map_err(err)?;
    let oid = repo.commit(None, &sig, &sig, message, &tree, &[&head, &their])?;
    move_head_to(
        &repo,
        &head_ref_name(&repo)?,
        oid,
        CheckoutMode::Safe,
        "joy-vcs: merge",
    )?;
    repo.cleanup_state().ok();
    resolved.sort();
    Ok(JoyMerge {
        merged: true,
        commit: Some(oid.to_string()),
        resolved,
    })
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
    crate::merge::merge_yaml_doc(&base, &ours, &theirs)
        .ok()
        .map(|s| s.into_bytes())
}

/// Every Joy YAML file the merge resolves: any `.yaml` under `.joy/`
/// (items, job items, config, members, ...), as it always did.
fn is_joy_yaml(path: &str) -> bool {
    path.starts_with(".joy/") && path.ends_with(".yaml")
}

/// Files outside `.joy` that joy renders itself (`SECURITY.md`, the
/// `.gitattributes` and the managed block of `.gitignore`). Different joy
/// versions on the desktop and on the server render them differently, so
/// a conflict in one is nobody's work: the forge side stands and the
/// reconcile renders them again afterwards.
fn is_joy_rendered_file(path: &str) -> bool {
    matches!(path, "SECURITY.md" | ".gitattributes" | ".gitignore")
}

/// The forge side of a file that holds joy's managed block next to a
/// person's own lines: the forge's text, plus the local lines outside
/// joy's block that the forge side lacks, so a person's own ignore entry
/// is not lost with the block.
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

/// AcceptJob's merge (JP-006D-28): refuse when the branch diff (merge
/// base..branch) touches `.joy/` — job branches must not carry item state;
/// `.joy` changes ride main via the joywork landing — then merge the
/// branch into main.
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
                 .joy changes ride main (JP-006D-28)"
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

/// Merge `branch` into the current branch (main) with a merge commit and
/// return the new commit id. Code changes (branch) and record changes
/// (main) touch different files, so the merge is clean; a genuine conflict
/// is surfaced as an error rather than a fake success.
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

    // Collect per-file patches by walking the diff.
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

/// Branch state of a checkout for the web header (JP-0062): current branch,
/// all local branches, ahead/behind vs the remote counterpart.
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

/// Make sure `branch` exists as a LOCAL branch, creating it from the
/// remote-tracking ref when only the forge has it (JP-0126-72: a member's
/// worktree starts on the branch's forge tip, never on somebody's HEAD).
/// Errors when neither side knows the branch. Never moves HEAD.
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

/// Bring EVERY branch of the forge into the remote-tracking refs, the way
/// [`fetch_branch`] does for the working branch alone (JP-0126-72: the
/// branch list a member chooses from is the forge's, not the clone's
/// memory of its first day). FETCH_HEAD is not touched. Returns the
/// branch names the forge advertises.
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
            // The tracking refs are named after the CONFIGURED remote,
            // which is read before the contact: the contact itself may
            // run over an anonymous remote, either because the ssh
            // config renames the host (`contact_remote`) or because it
            // is the https twin, and an anonymous remote has no name.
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

/// The forge's default branch as the clone recorded it (`origin/HEAD`,
/// JP-0126-72): `None` when the clone carries no such pointer.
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

/// Switch the checkout to `branch` — creating a local branch from the
/// remote-tracking ref when only the remote has it. Tree first, HEAD
/// second: the reverse order leaves HEAD on the new branch with the old
/// worktree when checkout fails or is partial, which reads as dirty and
/// blocks every further switch (JAPP-0097).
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
        // a directory inside the repository is not a repository of its own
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
        // a branch that has a commit is not moved
        set_unborn_branch(&repo_dir, "other").unwrap();
        assert_eq!(repo.head().unwrap().name().ok(), Some("refs/heads/trunk"));
    }
}

#[cfg(test)]
mod clean_filter_tests {
    use super::*;

    /// The audit the rule asks for, as a fact rather than an assumption:
    /// libgit2 runs NO external filter. A `filter=lfs` path committed
    /// through git2 would carry the file's own bytes where git would
    /// have stored a pointer, and nobody would notice until the next
    /// clone.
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
        // ...and the attribute is readable, which is what the guard reads.
        assert_eq!(
            external_filter(&repo, Path::new("big.bin")).as_deref(),
            Some("lfs")
        );
        assert_eq!(external_filter(&repo, Path::new(".gitattributes")), None);
    }

    /// So a commit path with a person behind it refuses such a path by
    /// name instead of writing it wrong.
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

    /// A DELETED filtered path is not refused: there is no content for a
    /// filter to have rewritten, so committing the deletion is what
    /// `git add -A` followed by `git commit` did, and refusing it would
    /// leave a person unable to record a release after deleting an
    /// asset.
    #[test]
    fn a_deleted_filtered_path_is_not_a_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = git2::Repository::init(root).unwrap();
        std::fs::write(root.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
        // Tracked the way git would have left it: the pointer git's own
        // clean filter wrote, committed. Seeded through git2 directly,
        // because joy's own commit verbs are the ones under test and
        // they refuse exactly this.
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

    /// `commit_all` is the platform's job worktree, where nobody can act
    /// on that refusal and where an all-or-nothing abort throws away
    /// every other path the agent wrote in the job. It leaves the
    /// filtered path out, says so in the log, and commits the rest.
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
        // ...and it is still there for whoever can commit it properly.
        assert!(root.join("big.bin").is_file());
    }

    /// The two verbs a PERSON's checkout still reaches, which the first
    /// audit missed because they were new: the desktop's
    /// release record is `add_all` plus `commit` (release_ops.rs:343),
    /// and before the git2 only move those were `git add -A` and
    /// `git commit`, which DID run the person's clean filter. Now they
    /// refuse the path instead of writing the file where the pointer
    /// belongs, and the index is left exactly as it was.
    #[test]
    fn the_verbs_a_persons_checkout_reaches_refuse_a_filtered_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = git2::Repository::init(root).unwrap();
        std::fs::write(root.join(".gitattributes"), "*.psd filter=lfs -text\n").unwrap();
        std::fs::write(root.join("art.psd"), "pointer, please").unwrap();

        // 1. the staging verb: this is where a file becomes a blob.
        let failed = stage_all(root).expect_err("a filtered path is refused");
        let text = failed.to_string();
        assert!(text.contains("art.psd"), "{text}");
        assert!(text.contains("filter=lfs"), "{text}");
        let index = repo.index().unwrap();
        assert!(
            index.get_path(Path::new("art.psd"), 0).is_none(),
            "nothing was written to the index"
        );

        // 2. the commit verb, for an entry that got in some other way.
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("art.psd")).unwrap();
        index.write().unwrap();
        let failed = commit_index(root, "bump to v1.2.3 [no-item]", "T", "t@example.com")
            .expect_err("a commit of a filtered path is refused wherever the entry came from");
        let text = failed.to_string();
        assert!(text.contains("art.psd"), "{text}");
        assert!(repo.head().is_err(), "no commit was written: {text}");
    }

    /// ...and the same two verbs are untouched in a checkout that has
    /// no such attribute, including the release record shape the
    /// desktop runs: stage everything, commit the index.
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

        // A second round, where the path is tracked and CHANGED: that is
        // `update_all`'s half of `git add -A`, and the guard sits on it
        // too.
        std::fs::write(root.join("Cargo.toml"), "version = \"0.0.3\"\n").unwrap();
        stage_all(root).unwrap();
        assert!(commit_index(root, "bump to v0.0.3 [no-item]", "T", "t@example.com").is_ok());
    }

    /// The sentence `joy release record` prints when something of the
    /// person's was skipped has to be true. `worktree_dirty` counts
    /// untracked files and answers `true` on an unreadable checkout, so
    /// it said so in nearly every real repository, including ones where
    /// nothing of the person's was staged at all.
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

    /// A repository without such an attribute is untouched by the
    /// guard: every ordinary checkout commits exactly as before.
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

    /// The proxy of THIS contact reaches the failure.
    /// joy's own decision travels in a cell, because the alternative is
    /// a parameter on fifteen call sites, and `contact_failed` puts it
    /// into the evidence: a 407 then names the machine in the middle
    /// and never the forge.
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

    /// the promise is absolute: the proxy password never appears in
    /// a log line or an error text. libgit2 has one message that echoes
    /// the proxy URL joy built straight back ("invalid URL: '%s'",
    /// http.c:340-342), so the detail line takes the credential out of
    /// libgit2's own words whenever this contact carried one.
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

    /// Open mode: the e-mail is the member, and the display name is
    /// the git config name only when that config maps to this member.
    #[test]
    fn an_open_mode_signature_carries_the_member_as_the_address() {
        assert_eq!(
            member_signature(None, "scotty@example.com", Some("Scotty")).unwrap(),
            ("Scotty".to_string(), "scotty@example.com".to_string())
        );
        // no name joy can attribute: the member id stands in for it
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

    /// Anonymous mode (ADR-042): the opaque id in BOTH fields, and
    /// no git config name can smuggle a person's name into a commit.
    #[test]
    fn an_anonymous_signature_is_the_opaque_id_in_both_fields() {
        let id = crate::member_id::opaque_member_id(&"ab".repeat(32)).unwrap();
        assert!(crate::member_id::is_opaque_member_id(&id));
        assert_eq!(
            member_signature(None, &id, Some("Scotty")).unwrap(),
            (id.clone(), id.clone())
        );
    }

    /// The gate every commit goes through: `signature_now` is
    /// the only way joy builds a signature, so an empty display name can
    /// no longer reach libgit2 as "failed to parse signature", and an
    /// anonymous member id cannot pick up a name on the way in.
    #[test]
    fn every_commit_passes_the_signature_gate() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        stage_paths(dir.path(), &["a.txt"]).unwrap();

        // A member with no configured name: the member stands in for it,
        // where git2 would have refused the empty string outright.
        let oid = commit_index(dir.path(), "first", "", "scotty@example.com").unwrap();
        let commit = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap();
        assert_eq!(commit.author().name().ok(), Some("scotty@example.com"));
        assert_eq!(commit.author().email().ok(), Some("scotty@example.com"));

        // An anonymous member id keeps both fields, whatever name a
        // caller carries beside it.
        let id = crate::member_id::opaque_member_id(&"cd".repeat(32)).unwrap();
        std::fs::write(dir.path().join("a.txt"), "b").unwrap();
        stage_paths(dir.path(), &["a.txt"]).unwrap();
        let oid = commit_index(dir.path(), "second", "Scotty", &id).unwrap();
        let commit = repo
            .find_commit(git2::Oid::from_str(&oid).unwrap())
            .unwrap();
        assert_eq!(commit.author().name().ok(), Some(id.as_str()));
        assert_eq!(commit.author().email().ok(), Some(id.as_str()));

        // Nobody at all: the typed error, not libgit2's parse failure.
        let err = commit_index(dir.path(), "third", "Scotty", "  ").unwrap_err();
        assert!(err.to_string().starts_with("not signed in"), "{err}");
    }

    /// A commit joy writes carries joy's own paths and nothing
    /// else, and a person's half staged work neither rides along nor
    /// hides joy's change behind a whole tree comparison.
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

        // A deletion under joy's own paths is a change like any other.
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

    /// Two pictures around a write name the paths that write changed,
    /// and only those (JOY-02CF-EE).
    #[test]
    fn two_pictures_name_what_was_written_between_them() {
        let dir = tempfile::tempdir().unwrap();
        git2::Repository::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("kept.txt"), "committed").unwrap();
        std::fs::write(dir.path().join("gone.txt"), "committed").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "ignored.txt\n").unwrap();
        stage_paths(dir.path(), &["kept.txt", "gone.txt", ".gitignore"]).unwrap();
        commit_index(dir.path(), "first", "m", "m@e.c").unwrap();

        // what lay around before: one edit of the person's, one new file
        std::fs::write(dir.path().join("kept.txt"), "the person's edit").unwrap();
        std::fs::write(dir.path().join("theirs.txt"), "untracked").unwrap();
        let before = checkout_picture(dir.path());
        assert_eq!(
            before.keys().collect::<Vec<_>>(),
            ["kept.txt", "theirs.txt"],
            "a clean path is not in the picture"
        );

        // the write: a new file, a removed one, an ignored one; and the
        // person's untracked file is merely staged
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

    /// JOY-02B9-B0: staging one file touches that file's entry and no
    /// other. What else changed in the working tree, tracked or new,
    /// stays out of the index, as it did when the path was a filter on
    /// a walk of the whole tree.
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

        // A change to the staged file goes in on the next call.
        std::fs::write(dir.path().join(".joy/items/a.yaml"), "id: a\ntitle: b").unwrap();
        stage_paths(dir.path(), &[".joy/items/a.yaml"]).unwrap();
        assert_eq!(
            staged_content(&repo, ".joy/items/a.yaml").as_deref(),
            Some("id: a\ntitle: b")
        );
    }

    /// A file that is gone leaves the index, a directory that is gone
    /// takes its entries with it, and a path the index never held is
    /// not an error.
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

    /// `.gitignore` keeps an untracked file out and does not stop a
    /// tracked one from being updated, which is what `git add` does.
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
        // asked in a subdirectory: what lies under it, relative to it
        assert_eq!(tracked_files(&root.join("sub")), vec!["docs/own.md"]);
        // no repository: nothing, no failure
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

    /// JOY-02BA-45: joy's own writes are staged with the ignore check
    /// and the staging over one open. An ignored path is left out even
    /// when it is tracked, which is the rule `auto_git_add` always had,
    /// and the paths that were staged come back for the commit scope.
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

        // Nothing but ignored paths: nothing staged, and no error.
        let staged = stage_unignored_paths(dir.path(), &[".joy/local.yaml"]).unwrap();
        assert!(staged.is_empty());

        // A deletion of joy's own file is staged like any other write.
        std::fs::remove_file(dir.path().join(".joy/items/a.yaml")).unwrap();
        let staged = stage_unignored_paths(dir.path(), &[".joy/items/a.yaml"]).unwrap();
        assert_eq!(staged, vec![".joy/items/a.yaml"]);
        assert_eq!(staged_content(&repo, ".joy/items/a.yaml"), None);
    }

    /// Several local config values come back in the order they were
    /// asked for, an unset one as `None`, and outside a working tree
    /// there is no answer at all.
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

    /// A directory is still staged as a whole: what is new or changed
    /// beneath it goes in, and nothing beside it.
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

    /// `dir` may sit below the repository root; the path is given
    /// relative to it.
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

    /// No member, no commit, and the sentence says what to do.
    #[test]
    fn a_signature_without_a_member_is_the_typed_error() {
        let err = member_signature(None, "   ", Some("Scotty")).unwrap_err();
        assert!(err.to_string().starts_with("not signed in"), "{err}");
        // the command line has no picker, so the sentence names its remedy
        assert!(err.to_string().contains("--user <address>"), "{err}");
        assert!(matches!(err, crate::error::JoyError::UnknownActingMember));
    }

    /// A forge that accepts the connection and then says nothing, the way
    /// Codeberg's proxy did on 2026-09-03 before its own 504 at thirty
    /// seconds: the fetch gives up on our socket bound (JP-0115-EC), not
    /// on the forge's. The listener answers nothing for longer than the
    /// bound, so the fetch's return is the bound firing.
    #[test]
    fn a_silent_forge_is_given_up_on_within_the_bound() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            // accept and hold every connection without a byte in reply
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept() {
                held.push(stream);
                if held.len() > 8 {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                }
            }
        });
        let tmp = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(tmp.path()).unwrap();
        let sig = git2::Signature::now("Seed", "seed@example.com").unwrap();
        let tree = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "seed", &tree, &[])
            .unwrap();
        repo.remote("origin", &format!("http://127.0.0.1:{port}/silent.git"))
            .unwrap();

        let started = std::time::Instant::now();
        let result = fetch_branch(tmp.path(), &Auth::token("x"));
        let took = started.elapsed();
        let error = result.expect_err("a silent forge cannot deliver a branch");
        // and the state is "nobody answered", not a certificate fault:
        // the bound surfaces as libgit2's raw EAGAIN under class Ssl
        // (JOY-0278-85), and the classifier reads it for what it is
        let sentence = error.to_string();
        assert_eq!(
            crate::vcs::contact::failure_of(&error),
            crate::vcs::contact::Failure::Offline,
            "the bound fired: {sentence}"
        );
        assert!(
            sentence.contains("No connection to 127.0.0.1"),
            "the sentence names the host: {sentence}"
        );
        // libgit2's own words stay in the detail line, and
        // where joy's own bound fired instead there are none: WinHTTP
        // reads neither libgit2 option and never returned, so the
        // detail is joy's own sentence and says so (`super::bound`).
        let detail = crate::vcs::contact::detail_of(&error).unwrap_or_default();
        assert!(!sentence.contains("libgit2"), "sentence {sentence:?}");
        assert!(
            detail.starts_with("libgit2:") || detail.starts_with("joy:"),
            "sentence {sentence:?}, detail {detail:?}"
        );
        #[cfg(windows)]
        assert!(
            detail.starts_with("joy:"),
            "WinHTTP has no socket bound, so this must be joy's own: {detail:?}"
        );
        assert!(
            took >= std::time::Duration::from_secs(10) && took < std::time::Duration::from_secs(25),
            "gave up after {took:?}: expected joy's own bound or the 15s socket bound, not the forge's timing"
        );
        assert_eq!(
            unsafe { git2::opts::get_server_connect_timeout_in_milliseconds() }.unwrap(),
            10_000
        );
    }

    /// Local end-to-end against a bare "forge" repo: clone, commit, push,
    /// pull. No network, real git2 semantics.
    /// What a forge does to a Joy project: two branches touch the same
    /// item and the same day log, and plain git cannot put them back
    /// together (JOY-02AC-53). merge_resolving_joy applies the rules
    /// .gitattributes only names.
    #[test]
    fn a_ci_merge_resolves_items_and_logs_itself() {
        let dir = std::env::temp_dir().join(format!("joy-ci-merge-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let repo = git2::Repository::init(&dir).unwrap();
        // These fixtures compare file bytes. A Windows runner has
        // core.autocrlf=true globally, and the checkout below would then
        // hand the log back with CRLF while the assertion reads LF.
        repo.config()
            .unwrap()
            .set_bool("core.autocrlf", false)
            .unwrap();
        let sig = git2::Signature::now("Tester", "tester@example.com").unwrap();
        let write = |rel: &str, body: &str| {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        fn commit<'r>(
            repo: &'r git2::Repository,
            sig: &git2::Signature<'_>,
            msg: &str,
            parents: &[&git2::Commit<'_>],
        ) -> git2::Commit<'r> {
            let mut index = repo.index().unwrap();
            index
                .add_all(["."], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            index.write().unwrap();
            let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
            let oid = repo
                .commit(Some("HEAD"), sig, sig, msg, &tree, parents)
                .unwrap();
            repo.find_commit(oid).unwrap()
        }

        write(
            ".joy/items/D-1.yaml",
            "id: D-1\nstatus: new\nupdated: 2026-09-10T08:00:00Z\ndescription: the bug\n",
        );
        write(".joy/logs/2026-09-16.log", "08:00 D-1 item.created\n");
        let base = commit(&repo, &sig, "base", &[]);
        let default_branch = repo.head().unwrap().name().unwrap().to_string();
        repo.branch("target", &base, false).unwrap();

        // the target branch comments, so status stays and the log grows
        repo.set_head("refs/heads/target").unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write(
            ".joy/items/D-1.yaml",
            "id: D-1\nstatus: new\nupdated: 2026-09-16T10:05:00Z\ndescription: the bug\ncomments:\n- author: philipp@example.com\n  date: 2026-09-16T10:05:00Z\n  text: seen on iOS too\n",
        );
        write(
            ".joy/logs/2026-09-16.log",
            "08:00 D-1 item.created\n10:05 D-1 comment.added\n",
        );
        commit(&repo, &sig, "comment on the target branch", &[&base]);

        // the pull request branch starts the item, same day, same files
        repo.set_head(&default_branch).unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write(
            ".joy/items/D-1.yaml",
            "id: D-1\nstatus: in-progress\nupdated: 2026-09-16T09:12:00Z\ndescription: the bug\n",
        );
        write(
            ".joy/logs/2026-09-16.log",
            "08:00 D-1 item.created\n09:12 D-1 item.started\n",
        );
        commit(&repo, &sig, "start on the pull request branch", &[&base]);

        let outcome = merge_resolving_joy(
            &dir,
            "target",
            "Merge target into the pull request branch",
            "Joy CI",
            "tester@example.com",
        )
        .expect("the merge resolves");
        assert!(outcome.merged);
        assert_eq!(
            outcome.resolved,
            vec![".joy/items/D-1.yaml", ".joy/logs/2026-09-16.log"]
        );

        // both sides survive: the status from here, the comment from there
        let item = std::fs::read_to_string(dir.join(".joy/items/D-1.yaml")).unwrap();
        assert!(item.contains("status: in-progress"), "item was {item}");
        assert!(item.contains("seen on iOS too"), "item was {item}");
        // the log carries both lines, once each, in time order
        let log = std::fs::read_to_string(dir.join(".joy/logs/2026-09-16.log")).unwrap();
        assert_eq!(
            log,
            "08:00 D-1 item.created\n09:12 D-1 item.started\n10:05 D-1 comment.added\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A disagreement outside Joy's own files is not ours to settle: the
    /// merge stops and says which file (JOY-02AC-53).
    #[test]
    fn a_ci_merge_stops_on_a_real_conflict() {
        let dir = std::env::temp_dir().join(format!("joy-ci-merge-stop-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let repo = git2::Repository::init(&dir).unwrap();
        repo.config()
            .unwrap()
            .set_bool("core.autocrlf", false)
            .unwrap();
        let sig = git2::Signature::now("Tester", "tester@example.com").unwrap();
        let write = |rel: &str, body: &str| std::fs::write(dir.join(rel), body).unwrap();
        fn commit<'r>(
            repo: &'r git2::Repository,
            sig: &git2::Signature<'_>,
            msg: &str,
            parents: &[&git2::Commit<'_>],
        ) -> git2::Commit<'r> {
            let mut index = repo.index().unwrap();
            index
                .add_all(["."], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            index.write().unwrap();
            let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
            let oid = repo
                .commit(Some("HEAD"), sig, sig, msg, &tree, parents)
                .unwrap();
            repo.find_commit(oid).unwrap()
        }
        write("README.md", "one\n");
        let base = commit(&repo, &sig, "base", &[]);
        let default_branch = repo.head().unwrap().name().unwrap().to_string();
        repo.branch("target", &base, false).unwrap();
        repo.set_head("refs/heads/target").unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write("README.md", "their line\n");
        commit(&repo, &sig, "theirs", &[&base]);
        repo.set_head(&default_branch).unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write("README.md", "our line\n");
        commit(&repo, &sig, "ours", &[&base]);

        let err = merge_resolving_joy(&dir, "target", "m", "Joy CI", "tester@example.com")
            .expect_err("a real conflict stops the merge");
        assert!(err.to_string().contains("README.md"), "message was {err}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// JP-017A-0C, JOY-02DC-DA: a server checkout never initialises its
    /// submodules, and a fast-forward leaves their index entries at the
    /// clone's pointers. A .joy commit (and a commit of named paths) takes
    /// every other path from HEAD, so it never turns a pointer back.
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
        // the submodule moves on the forge after the clone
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
        // and each carried its own change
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

        // Seed the forge with an initial commit holding a .joy marker.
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

        // Write, commit, push, and see it arrive via a second pull.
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

    /// A job worktree: branch off the checkout, change code (not just .joy),
    /// commit all, push the branch to the bare forge, verify it landed —
    /// and verify `.joy` changes never reach the branch commit
    /// (JP-006D-28: item state rides main, not job branches).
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

        // job worktree on a fresh branch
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

        // the branch is on the forge with the code change, .joy untouched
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

        // a worktree with ONLY .joy noise yields no commit at all
        assert!(commit_all(&wt, "noise", "c", "c@e").unwrap().is_none());

        prune_worktree(&checkout, "job-abc", &wt);
        std::fs::remove_dir_all(&base).ok();
    }

    /// AcceptJob's freeze (JP-006D-28): a job branch whose diff touches
    /// `.joy/` is refused; a clean branch merges.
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

        // a dirty branch: code plus a direct .joy commit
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

        // a clean branch passes the freeze and merges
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

    /// A branch born on the forge after the clone (JP-0126-72): fetch_heads
    /// learns it, ensure_local_branch stands it up at the forge's tip with
    /// its upstream, and neither writes FETCH_HEAD.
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
        // idempotent
        ensure_local_branch(&rig.clone_dir, "feat").unwrap();
    }

    /// The list a member chooses from is the forge's (JP-0126-72): a
    /// local-only branch stays off it, a forge branch is on it.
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

    /// A branch a worktree holds (a job's) is listed with its worktree,
    /// and a member still gets a read-only view of it beside the job's
    /// tree that follows the branch as it moves (JP-0126-72).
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

        // the job commits on its branch; the view follows on the next call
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

    /// A job forks from the member's branch (platform JP-0128-0F): its
    /// worktree is added FROM the branch's linked worktree, and the clone
    /// still registers and lists it like every other.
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

    /// The clone remembers the forge's default branch (origin/HEAD).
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

    /// THE invariant this engine exists for: no verb ever writes
    /// FETCH_HEAD. It is the one file git updates without a lock, and
    /// sharing it tore syncs apart twice (JP-00DB-61, JAPP-0198-EA).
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
        // an absent side ref (chats of a project that never pushed them)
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

    /// ONE advertisement answers for several refs: the working
    /// branch and a side ref come back from the same contact, and a ref
    /// the forge does not have is simply absent. This is what turns a
    /// poll tick that watches two refs into one contact.
    #[test]
    fn one_advertisement_answers_for_several_refs() {
        let rig = rig();
        let auth = Auth::token("");
        // a side ref on the forge, the way the chat store pushes one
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

        // the single ref verb is that same advertisement, one name wide
        assert_eq!(
            ls_remote_ref(&rig.clone_dir, &auth, "refs/joy/chats").unwrap(),
            Some(tip.to_string())
        );
        assert_eq!(
            ls_remote_ref(&rig.clone_dir, &auth, "refs/joy/absent").unwrap(),
            None
        );
    }

    /// The 30-second re-clone loop of 2026-08-25: a forge WITHOUT
    /// refs/joy/chats must not poison anything — every round lands, and
    /// a stale tracking ref from earlier days is cleaned up.
    #[test]
    fn a_forge_without_a_chats_ref_is_harmless() {
        let rig = rig();
        let auth = Auth::token("");
        let repo = git2::Repository::open(&rig.clone_dir).unwrap();
        // a stale tracking ref from an earlier sync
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

    /// A branch renamed or deleted on the forge is said out loud
    /// (JP-00DB-61 follow-up de0d186), not reported as corruption.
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

    /// Divergence is the NORMAL case under write-behind: the remote moves,
    /// the local side has its own `.joy` commit, and pull_merge produces a
    /// YAML-merged commit carrying the ACTING MEMBER as author
    /// (JP-00DE-11), never the server.
    #[test]
    fn diverged_histories_merge_yaml_aware_under_the_members_name() {
        let rig = rig();
        let auth = Auth::token("");
        // the one shared item file, in the place joy keeps items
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
        // remote side: title changes
        std::fs::write(
            rig.seed.join(".joy/items/X-1.yaml"),
            "id: X-1\ntitle: forge\n",
        )
        .unwrap();
        commit_everything(&seed_repo, "remote change");
        push_current_branch(&seed_repo);
        // local side: a new field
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
        // and the result pushes: nothing left ahead or behind afterwards
        push(&rig.clone_dir, &auth).unwrap();
        let (ahead, behind) = ahead_behind(&rig.clone_dir).unwrap();
        assert_eq!((ahead, behind), (0, 0));
    }

    /// Seed two tracked files on the forge and bring the clone to them.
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

    /// The remote changes `file` to `text` and the clone fetches it.
    fn remote_changes(rig: &Rig, file: &str, text: &str) {
        let seed_repo = git2::Repository::open(&rig.seed).unwrap();
        std::fs::write(rig.seed.join(file), text).unwrap();
        commit_everything(&seed_repo, "remote moves");
        push_current_branch(&seed_repo);
        fetch_branch(&rig.clone_dir, &Auth::token("")).unwrap();
    }

    /// VCS1-01: a person's uncommitted change to a tracked file the
    /// fast-forward does not touch stays; the paths it does change move.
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

    /// VCS1-01: when the fast-forward would overwrite the change, it
    /// stops with the typed error naming the path, and neither the branch
    /// nor the file moved.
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
        // the merge verb takes the same road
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

    /// VCS1-01: a real merge keeps a locally modified tracked file it
    /// does not touch (the file really differs from HEAD).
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

    /// VCS1-01: a merge that would change a locally modified tracked
    /// file stops with the typed error and moves nothing.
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

    /// The owner of a checkout (the server) overwrites the dirty file.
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

    /// The owned merge overwrites the dirty file the merge changes.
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

    /// VCS1-02: a conflict in any file the `.gitattributes` block names
    /// still merges through the YAML engine (members, boards and the
    /// project defaults among them).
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

    /// Every `.yaml` under `.joy/` goes through the YAML merge, as before.
    #[test]
    fn the_merge_rule_names_every_yaml_under_joy() {
        assert!(is_joy_yaml(".joy/members/a.yaml"));
        assert!(is_joy_yaml(".joy/config/boards/b.yaml"));
        assert!(is_joy_yaml(".joy/project.defaults.yaml"));
        assert!(is_joy_yaml(".joy/jobs/X-JOB-1.yaml"));
        assert!(is_joy_yaml(".joy/other.yaml"));
        assert!(!is_joy_yaml("README.yaml"));
    }

    /// VCS1-02: a conflict in a file joy renders itself takes the forge
    /// side; the reconcile renders it again.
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

    /// A conflict in `.gitignore` takes the forge side but keeps a
    /// person's own line outside joy's block.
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

    /// VCS1-02: both sides changed `README.md`; the merge is no business of
    /// joy's, so it ends with the paths and changes nothing.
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

    /// On a checkout joy owns the same conflict takes the forge side and
    /// the merge succeeds, as it always did on the server.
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

    /// A hand-wired repo may call its remote anything: the tracking ref
    /// follows the RESOLVED remote's name, never a hardwired "origin".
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

    /// The plain catch-up: remote moved, local clean, the fetch + ff pair
    /// brings the clone current without inventing commits.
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

        // push rejects (non-ff), merge unites, push succeeds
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

    /// The user name and the password inside a plaintext credential.
    ///
    /// git2 0.21 exposes no accessor for either (`Cred` holds one raw
    /// pointer and hands out only `credtype`), so the test reads
    /// libgit2's own public struct, `git_credential_userpass_plaintext`
    /// from include/git2/credential.h: the credential header, then the
    /// two strings. This is the only way to see what joy would send
    /// over the wire. The credential is leaked, which is what a test
    /// can afford.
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

    /// The claim decides the shape, and the FIRST attempt carries it.
    /// This is the acceptance sentence for a GitHub Enterprise
    /// Server host whose name says nothing about GitHub: without the
    /// claim there is no first attempt that can be right, because the
    /// engine's table knows three hosts and guesses at none.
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
        // Then the chain, and its sentence names the token as well as
        // what came after it.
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

    /// The callback honours the `allowed` mask. Without
    /// it, an insteadOf rewrite to ssh makes libgit2 answer
    /// "authentication callback returned unsupported credentials type"
    /// (ssh_libssh2.c:415-418) and the person is told the token is
    /// wrong.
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

        // And the ssh URL an insteadOf rewrite produces: libgit2 asks
        // for the user name first, then for a key. Whatever this
        // machine's agent and key files hold, a user-and-password
        // credential is the one answer that must not come back.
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

    /// Each forge wants its own name in front of the token. Sending
    /// GitHub's convention to Codeberg is what made a valid token look
    /// like an unsupported authentication method (JP-00D8-94).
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

    /// The table knows three hosts and guesses at no other, which is
    /// what the rules say it holds. A Gitea that answers at
    /// `github.internal.example` would otherwise be classified as
    /// GitHub Enterprise by its name alone, be sent `x-access-token`,
    /// and never be offered `oauth2` either, because the second shape
    /// is kept for hosts no table knows: a valid token would look
    /// refused.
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
        // A token host is the platform or a worker: never asked.
        assert_eq!(Auth::token("t").host_kind(), HostKind::Background);
        assert_eq!(
            Auth::token_for("t", ForgeKind::GitLab).claimed_kind(),
            Some(ForgeKind::GitLab)
        );
        assert_eq!(Auth::token("t").claimed_kind(), None);
    }

    /// The normal case stays the normal case: a remote the ssh config
    /// does not rename is handed to libgit2 exactly as configured, with
    /// its name and its refspecs. The rewrite itself, and the settings
    /// that keep coming from the alias's own `Host` block, are pinned
    /// in tests/components/ssh_config_alias.rs, which owns HOME.
    /// `remote.<name>.pushurl`, which git honours for a push and
    /// libgit2 only half does: it picks the transport from the push url
    /// and then hands the local transport `remote->url`
    /// (transports/local.c:396-397), so the shape "fetch from the forge,
    /// push to a path on this machine" failed with "failed to resolve
    /// path <the https url>". joy dials the push url itself.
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

    /// A remote without a push url is the named remote in both
    /// directions, so nothing about the ordinary case changes.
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

    /// git applies an `insteadOf` rule before ssh ever reads its
    /// config, and so does libgit2 (remote.c:254-255, :509-510). Where
    /// there is such a rule, joy's own `HostName` rewrite stands back,
    /// so the rule's target is what is dialled.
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
        // With no git config in hand the chain is exhausted at once,
        // and the sentence says which host and why.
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

    /// JOY-02A7-A2 finding 5: a machine with NO credential for a host is
    /// not signed in, and the classifier has to be able to read that off
    /// the error the chain returns. `Error::from_str` carried class
    /// `Invalid` and the generic code, which falls through every rule of
    /// The rule to `error`: the person was told "GitHub answered with an
    /// error." with no next step, for a forge that had answered nothing
    /// at all.
    #[test]
    fn an_exhausted_chain_is_needs_sign_in_and_not_an_error() {
        for url in ["https://github.com/o/r.git", "ssh://git@github.com/o/r.git"] {
            let mut chain = LocalChain::new(HostKind::Background);
            let mut error = None;
            // The https chain offers the helper and the ssh chain its
            // own candidates; both end with nothing, which is the case
            // under test. DEFAULT is answered once with "I have
            // nothing" before the chain gives up, exactly as libgit2
            // re-enters the callback.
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

    /// JOY-02A7-A2 finding 6: on Windows the agent is offered even when
    /// joy's own probe found none, and the note that goes with it says
    /// joy does not know what that agent holds. The refusal note then
    /// may not claim it held identities: the two sentences stood side
    /// by side in one detail line and contradicted each other.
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
        // An agent joy DID find keeps the sentence it earned.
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
        // And it does not loop for ever when a forge keeps asking.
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

    /// the pre-validation, at the one place it acts: an ssh contact
    /// stops before libgit2 opens a socket and reads the line number
    /// instead of "error reading known_hosts", and no other transport
    /// even looks at the file. The host is a name no ssh config can
    /// hold an opinion about, so the answer is the guard's and not the
    /// machine's.
    #[test]
    fn a_broken_known_hosts_file_stops_an_ssh_contact_with_the_line_number() {
        let sentence = || Some("/home/troi/.ssh/known_hosts line 7: ... ".to_string());
        let ssh = "git@known-hosts.invalid:owner/repo.git";
        let refused = guard_transport_with(Some(ssh), sentence).expect_err("the file is broken");
        assert!(refused.to_string().contains("line 7"), "{refused}");
        // a file libssh2 can read lets the same contact through
        assert!(guard_transport_with(Some(ssh), || None).is_ok());
        // and nothing else reads known_hosts at all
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
    //! The rules the engine applies BETWEEN two legs of a plan.
    //! The twin push itself has a
    //! real forge behind it in `tests/end-to-end/rust/network/forge_twin_push.rs`; what is
    //! decided here is which failure is followed and which row it
    //! writes, and neither needs a socket.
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

    /// The rule names ONE refusal, and the engine follows that one
    /// and no other. A DNS fault or a refused host key says nothing
    /// about the person's ssh credential, and following it to the twin
    /// would spend a second contact and report the wrong cause.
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

    /// The twin has exactly one refusal it may be followed for too: the
    /// token it carried was refused. Every other verdict is one the
    /// forge already gave about this operation, and following it would
    /// hand the person the LAST leg's error instead - an ssh sign in
    /// prompt for an organisation that has not approved Joy, a second
    /// push of a ref the forge rejected by name, a second contact for a
    /// fault inside this checkout.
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

    /// A contact that handed nothing over proves nothing about a
    /// transport: a public repository answers the first request.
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

    /// The one place that implements it: the row is
    /// dropped as soon as one of the facts it was written under changes.
    /// Nothing else in the tree drops it, so deleting this rule's body
    /// has to fail here.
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

            // The same machine: the row stands.
            row(&written);
            assert_eq!(
                fresh_memory("github.com", &probe(&written), true)
                    .expect("the row survives an unchanged machine")
                    .state,
                TransportState::NoSshCredential
            );

            // An agent that appears is exactly the change the rule names.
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

            // So is a key file whose mtime moved.
            row(&written);
            let key_touched = SshSignals {
                keys: [("/home/scotty/.ssh/id_ed25519".to_string(), 222)]
                    .into_iter()
                    .collect(),
                ..written.clone()
            };
            assert!(fresh_memory("github.com", &probe(&key_touched), true).is_none());

            // The two states rule 3a does not name keep their rows
            // whatever the machine looks like: `ssh-failed` is the
            // forge's verdict and `ssh-worked` is a fact about the
            // credential, and neither is a claim about this machine's
            // chain.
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

    /// The same rule, from the other side: an https or a local remote
    /// runs no probe at all, so the empty signals it carries are not
    /// evidence that the machine changed. Two projects on one host, one
    /// over ssh and one over https, are the normal case, and every
    /// operation on the https one used to delete the ssh one's row.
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

    /// A review finding: the thread local rule 3b is
    /// read and cleared, and a refusal one operation left behind is
    /// never read as the next one's. `clone` fails outside any plan and
    /// clears nothing, so the clearing has to happen where the next leg
    /// starts.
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

    /// With neither an ssh credential nor a token there is
    /// nothing to probe with, and the answer is `needs_sign_in` and
    /// never `no_push_rights`. This is the Windows case rule 5.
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

    /// The branch and another ref land in one contact (JP-0169-C8); a
    /// ref the forge has not got takes its stale tracking ref away; a
    /// branch the forge has not got is the fault it always was.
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
        // the forge moves on, and grows a chats ref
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

        // the forge loses its chats ref: the stale tracking ref goes
        git2::Repository::open(&origin)
            .unwrap()
            .find_reference(CHATS_REF)
            .unwrap()
            .delete()
            .unwrap();
        let tips = fetch_branch_and(&clone, &auth, &[(CHATS_REF, CHATS_TRACKING_REF)]).unwrap();
        assert_eq!(tips, vec![None]);
        assert_eq!(ref_tip(&clone, CHATS_TRACKING_REF), None);

        // a branch the forge has not got
        sh(&["checkout", "-q", "-b", "elsewhere"], &clone);
        let e = fetch_branch_and(&clone, &auth, &[]).expect_err("no such branch on the forge");
        assert!(e.to_string().contains("not found on the forge"), "{e}");
    }
}
