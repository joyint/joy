// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! ONE failure vocabulary for every CLI command that contacts a forge. The
//! engine classifies (`vcs::contact`) and this module says the verdict. The
//! shape is the CLI's own and does not change with the command:
//!
//! ```text
//! <what did not happen>: <the one plain sentence>
//!   = note: state <word>; <what happens next>
//!   = help: <the one next step>
//!   = detail: <libgit2's own words, the operation, the sources tried>
//! ```
//!
//! `--json` and stdout. A contact that IS the command's answer prints the
//! envelope the rest of the CLI prints and exits 1 ([`Refusal::fail`]). A
//! contact that is NOT the command's answer (the chat delivery after a send,
//! which is best effort and never fatal) may not write to stdout at all in
//! `--json` mode, because stdout carries exactly one envelope and a second
//! object there is a corrupt answer. It goes to stderr as one JSON object
//! instead, with the same fields ([`Refusal::say_aside`]), so an agent reads
//! the same words wherever the contact sat.
//!
//! The rule binds the COMMAND and not only this module. A command whose answer
//! is the envelope says its own progress on stderr in that mode, because one
//! line in front of the object makes the object unparsable: `Pushing to
//! origin...{"version":1,...}` is not an answer an agent can read (`joy release
//! publish` does it through its own `say`).

use serde::Serialize;

use joy_core::error::JoyError;
use joy_core::plugins::remote::{self, Asking, Server};
use joy_core::vcs::contact::{self, Failure};
use joy_core::vcs::remote_url::{RemoteUrl, Transport};

use crate::output;

/// One failed forge contact, in the words a person and an agent both
/// read.
#[derive(Debug, Clone, Serialize)]
pub struct Refusal {
    /// The forge host joy really contacted.
    pub host: String,
    /// The state word: `needs_sign_in`, `offline`, ...
    pub state: &'static str,
    /// The one plain sentence for that state. Never libgit2's text.
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// libgit2's own words and the operation, for a person who has to
    /// debug a state none of the rules recognised.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Refusal {
    /// The refusal behind a [`JoyError`] from a forge contact. `remote` is the
    /// address joy contacted, read off the checkout's own remote: the
    /// classifier's sentence names its host, and a wrong server would send the
    /// person to sign in somewhere joy never talks to.
    pub fn of(remote: &str, error: &JoyError) -> Self {
        let host = &contact::host_of(remote);
        let failure = error.failure();
        let contact = error.contact();
        if failure == Failure::NeedsSignIn && is_unknown(remote) {
            return Self {
                host: host.to_string(),
                state: "unsupported",
                message: format!("No plugin handles {host}, so joy cannot sign in there."),
                action: Some(format!(
                    "`joy plugins` lists the plugins; `joy <PLUGIN> config set client-id <ID> \
                     --server {}` adds the server to one",
                    server_of(&url_of(remote), &[])
                )),
                detail: contact.and_then(|c| c.detail.clone()),
            };
        }
        Self {
            host: host.to_string(),
            state: failure.reason(),
            // The classifier's own sentence when it wrote one, else the
            // state's. Both are plain; neither is libgit2's.
            message: contact
                .map(|c| c.message.clone())
                .unwrap_or_else(|| failure.sentence(host)),
            action: contact
                .and_then(|c| c.action.clone())
                .or_else(|| action_line(failure, remote)),
            detail: contact.and_then(|c| c.detail.clone()),
        }
    }

    /// Says a refusal that is NOT the command's answer (chat delivery after a
    /// send, the healing push of a read). The command succeeded, so the exit
    /// code is unchanged and nothing goes to stdout. `headline` says what did
    /// not happen, `tail` what happens next.
    pub fn say_aside(&self, headline: &str, tail: &str) {
        if output::is_json() {
            // One line, on stderr, so the command's own stdout stays
            // exactly one envelope.
            if let Ok(line) = serde_json::to_string(self) {
                eprintln!("{line}");
                return;
            }
        }
        eprintln!("{headline}: {}", self.message);
        eprintln!("  = note: state {}; {tail}", self.state);
        if let Some(action) = &self.action {
            eprintln!("  = help: {action}");
        }
        if let Some(detail) = &self.detail {
            eprintln!("  = detail: {detail}");
        }
    }
}

impl Refusal {
    /// Ends the command with this refusal, for a command whose ANSWER is the
    /// contact (`joy release publish`). In `--json` mode the envelope goes to
    /// stdout and the process exits 1; otherwise the lines become the CLI's
    /// error.
    pub fn fail(self) -> anyhow::Error {
        if output::is_json() {
            let _ = output::emit(&self);
            std::process::exit(1);
        }
        let mut text = format!("{}\n  = note: state {}", self.message, self.state);
        if let Some(action) = &self.action {
            text.push_str(&format!("\n  = help: {action}"));
        }
        if let Some(detail) = &self.detail {
            text.push_str(&format!("\n  = detail: {detail}"));
        }
        anyhow::anyhow!(text)
    }
}

/// What every "sign in" text of this CLI ends with: the command of the plugin
/// that handles the remote, or a server's name or address.
pub fn sign_in_line(remote: &str, asking: &Asking) -> String {
    let url = url_of(remote);
    let plugins = match url.as_str() {
        "" => Vec::new(),
        url => remote::handling(url, asking),
    };
    match plugins.first() {
        Some(plugin) => {
            let server = server_of(&url, &plugin.servers(asking));
            format!("run `joy {} login --server {server}`", plugin.id())
        }
        None => "`joy plugins` lists the plugins that sign you in".to_string(),
    }
}

/// Whether the remote is on the web and no plugin handles it, a refused one
/// included.
fn is_unknown(remote: &str) -> bool {
    let url = url_of(remote);
    let web = RemoteUrl::parse(&url)
        .is_some_and(|one| matches!(one.transport, Transport::Https | Transport::Http));
    let asking = crate::plugins::asking(crate::plugins::root().as_deref());
    web && remote::handling(&url, &asking).is_empty()
        && remote::refused_for(None, &[(String::new(), url)], &asking).is_none()
}

/// A bare `host` or `host:port` means https.
fn url_of(remote: &str) -> String {
    let remote = remote.trim();
    match remote.is_empty() || remote.contains("://") || remote.contains(['@', '/']) {
        true => remote.to_string(),
        false => format!("https://{remote}"),
    }
}

/// The server of `url` as a person names it: its host where that suffices, else
/// its address. An SSH address says nothing about the web's, so the one among
/// the `known` servers counts.
fn server_of(url: &str, known: &[Server]) -> String {
    let Some(remote) = RemoteUrl::parse(url) else {
        return url.to_string();
    };
    match (remote.transport, remote.port) {
        (Transport::Https, None | Some(443)) => remote.host,
        (Transport::Https | Transport::Http, _) => remote.host_key(),
        _ => known
            .iter()
            .find(|server| contact::host_of(&server.address) == remote.host)
            .map_or(remote.host, |server| {
                server_of(&url_of(&server.address), &[])
            }),
    }
}

/// The command that allows the plugin for the remote.
fn allow_line(remote: &str, asking: &Asking) -> String {
    let url = url_of(remote);
    let mut plugins = remote::handling(&url, asking);
    plugins.extend(remote::refused_for(None, &[(String::new(), url)], asking));
    match plugins.first() {
        Some(plugin) => format!("run `joy plugins enable {}`", plugin.id()),
        None => "`joy plugins` lists the plugins and `joy plugins enable` allows one".to_string(),
    }
}

/// The help line for a failed contact, `None` for a state nobody can act on.
fn action_line(failure: Failure, remote: &str) -> Option<String> {
    let asking = || crate::plugins::asking(crate::plugins::root().as_deref());
    match failure {
        Failure::NeedsSignIn | Failure::ScopeMissing | Failure::NeedsSso => {
            Some(sign_in_line(remote, &asking()))
        }
        Failure::PluginNotAllowed => Some(allow_line(remote, &asking())),
        other => other.guidance().map(str::to_string),
    }
}

/// The remote of this checkout joy really contacts, `origin` or else the first
/// one, as joy dials it. Empty when there is none, and the sentences then name
/// no host rather than the wrong one.
pub fn remote_of_checkout(root: &std::path::Path) -> String {
    joy_core::vcs::forge::remote_url(root)
        .map(|url| joy_core::vcs::ssh_config::dialled_url(&url))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use joy_core::vcs::contact::ContactError;

    fn contact_error(failure: Failure, message: &str, detail: Option<&str>) -> JoyError {
        JoyError::Contact(Box::new(ContactError {
            failure,
            message: message.to_string(),
            detail: detail.map(str::to_string),
            action: None,
            next_try: None,
            self_imposed: false,
            renew_hint: false,
        }))
    }

    #[test]
    fn the_refusal_speaks_the_classifier_s_words() {
        let error = contact_error(
            Failure::NeedsSignIn,
            "Sign in to GitHub to sync.",
            Some("chats push; too many redirects or authentication replays"),
        );
        let refusal = Refusal::of("git@github.com:acme/api.git", &error);
        assert_eq!(refusal.state, "needs_sign_in");
        assert_eq!(refusal.message, "Sign in to GitHub to sync.");
        assert_eq!(
            refusal.detail.as_deref(),
            Some("chats push; too many redirects or authentication replays")
        );
    }

    #[test]
    fn a_server_is_named_by_its_host_where_that_suffices() {
        let known = [Server {
            name: "Ours".into(),
            address: "https://git.example.com:8443".into(),
        }];
        for (remote, named) in [
            ("github.com", "github.com"),
            ("https://github.com/acme/api.git", "github.com"),
            ("git.example.org:8443", "https://git.example.org:8443"),
            (
                "http://127.0.0.1:8123/acme/api.git",
                "http://127.0.0.1:8123",
            ),
            (
                "ssh://git@git.example.com:2222/acme/api.git",
                "https://git.example.com:8443",
            ),
            ("git@github.com:acme/api.git", "github.com"),
        ] {
            assert_eq!(server_of(&url_of(remote), &known), named, "{remote}");
        }
    }

    #[test]
    fn a_server_of_the_person_on_its_own_port_gets_the_command_of_its_plugin() {
        use joy_core::plugins::files::{Layer, PluginFiles, Server};
        let home = crate::plugins::tests::empty_home();
        let root = home.path().join("shop");
        let joy = joy_core::store::joy_dir(&root);
        std::fs::create_dir_all(&joy).unwrap();
        let project = joy_core::model::project::Project::new("Shop".into(), None);
        let project = serde_yaml_ng::to_string(&project).unwrap();
        std::fs::write(joy.join(joy_core::store::PROJECT_FILE), project).unwrap();
        std::fs::write(joy.join(joy_core::store::CONFIG_DEFAULTS_FILE), "").unwrap();
        std::env::set_current_dir(&root).unwrap();
        let files = PluginFiles::new("github").unwrap();
        for (layer, address) in [
            (Layer::Person, "http://git.example.org:8123"),
            (Layer::Project(&root), "https://git.example.net:8443"),
        ] {
            let server = Server {
                name: "Ours".into(),
                address: address.into(),
                values: Default::default(),
            };
            files.change_server(layer, &server).unwrap();
        }
        crate::plugins::register();
        let action = |failure, address: &str| {
            let error = contact_error(failure, "Not now.", None);
            let refusal = Refusal::of(&format!("{address}/acme/api.git"), &error);
            assert!(refusal.host.starts_with("git.example."));
            refusal.action.unwrap()
        };
        let address = "http://git.example.org:8123";
        assert_eq!(
            action(Failure::NeedsSignIn, address),
            format!("run `joy github login --server {address}`")
        );
        assert_eq!(
            action(Failure::PluginNotAllowed, address),
            "run `joy plugins enable github`"
        );
        let listed_by_the_project = action(Failure::NeedsSignIn, "https://git.example.net:8443");
        assert!(!listed_by_the_project.contains("login --server"));
    }

    #[test]
    fn a_server_no_plugin_handles_is_unsupported() {
        let error = contact_error(Failure::NeedsSignIn, "Sign in to sync.", None);
        let refusal = Refusal::of("https://git.example.com:8443/acme/api.git", &error);
        assert_eq!(refusal.state, "unsupported");
        assert_eq!(
            refusal.message,
            "No plugin handles git.example.com, so joy cannot sign in there."
        );
        let action = refusal.action.unwrap();
        assert!(
            action.contains("--server https://git.example.com:8443"),
            "{action}"
        );
    }

    #[test]
    fn a_local_fault_is_error_and_not_offline() {
        let error = JoyError::Git("the index has unresolved conflicts".into());
        let refusal = Refusal::of("codeberg.org", &error);
        assert_eq!(refusal.state, "error");
        assert_eq!(refusal.message, Failure::Error.sentence("codeberg.org"));
        assert!(refusal.detail.is_none());
    }

    #[test]
    fn the_organisation_wall_names_the_approval_page() {
        let page = "https://github.com/organizations/acme/settings/oauth_application_policy";
        let error = JoyError::Contact(Box::new(ContactError {
            failure: Failure::NeedsOrgApproval,
            message: Failure::NeedsOrgApproval.sentence("github.com"),
            detail: None,
            action: Some(page.to_string()),
            next_try: None,
            self_imposed: false,
            renew_hint: false,
        }));
        let refusal = Refusal::of("github.com", &error);
        assert_eq!(refusal.state, "needs_org_approval");
        assert_eq!(
            refusal.message,
            "Your organisation must approve Joy for this repository."
        );
        assert_eq!(refusal.action.as_deref(), Some(page));
    }

    #[test]
    fn a_state_without_a_step_offers_none() {
        let error = contact_error(Failure::RateLimited, "Codeberg is rate limiting us.", None);
        let refusal = Refusal::of("codeberg.org", &error);
        assert_eq!(refusal.state, "rate_limited");
        assert!(refusal.action.is_none());
    }

    #[test]
    fn the_json_shape_carries_the_state() {
        let error = contact_error(Failure::Offline, "No connection to codeberg.org.", None);
        let refusal = Refusal::of("codeberg.org", &error);
        let json = serde_json::to_string(&refusal).unwrap();
        assert!(json.contains(r#""state":"offline""#), "{json}");
        assert!(json.contains(r#""host":"codeberg.org""#), "{json}");
        assert!(!json.contains("detail"), "{json}");
    }
}
