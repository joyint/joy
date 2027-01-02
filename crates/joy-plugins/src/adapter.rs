// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Plugins as the answerers joy-core asks about remotes and repositories.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use joy_core::plugins::remote as core;
use joy_core::plugins::remote::Asking;
use joy_core::plugins::Error;

use crate::bindings::{remote as wit, repositories as wit_repositories};
use crate::plugin::{Plugin, Scope, QUESTION, WORK};
use crate::rights::Address;
use crate::servers::is_safe;
use crate::services::Server;

/// For how long the same question is not asked again.
const REUSE: Duration = Duration::from_secs(30);
/// The same for a question that failed.
const REUSE_REFUSAL_S: u32 = 5;

/// What a host decides about its plugins.
pub trait Hosting: Send + Sync {
    /// The plugins to ask, in this order.
    fn plugins(&self) -> Vec<Arc<Plugin>>;

    /// The plugins for remotes the person has refused. None of them is asked.
    fn refused(&self) -> Vec<Arc<Plugin>> {
        Vec::new()
    }

    /// What the person has allowed the plugin already. Nobody is asked now.
    fn allowed(&self, plugin: &Plugin, asking: &Asking) -> Option<Scope>;

    /// The servers in the plugin's settings. Nobody is asked now.
    fn servers(&self, plugin: &Plugin, asking: &Asking) -> Vec<Server> {
        self.allowed(plugin, asking)
            .map(|scope| scope.services.config.servers())
            .unwrap_or_default()
    }

    /// The same as [`Hosting::allowed`], and a host with a person in front of it may ask now.
    /// [`Error::NotAllowed`] says what is missing and how to give it.
    fn scope(&self, plugin: &Plugin, asking: &Asking) -> Result<Scope, Error>;
}

/// The plugins of one host, ready for [`core::register`].
pub struct Remotes {
    hosting: Arc<dyn Hosting>,
}

impl Remotes {
    pub fn new(hosting: Arc<dyn Hosting>) -> Remotes {
        Remotes { hosting }
    }

    fn remotes(&self, plugins: Vec<Arc<Plugin>>) -> Vec<Arc<dyn core::RemotePlugin>> {
        plugins
            .into_iter()
            .filter(|plugin| plugin.parts().remote)
            .map(|plugin| {
                Arc::new(Remote {
                    plugin,
                    hosting: self.hosting.clone(),
                }) as Arc<dyn core::RemotePlugin>
            })
            .collect()
    }
}

impl core::RemotePlugins for Remotes {
    fn list(&self, _: &Asking) -> Vec<Arc<dyn core::RemotePlugin>> {
        self.remotes(self.hosting.plugins())
    }

    fn refused(&self, _: &Asking) -> Vec<Arc<dyn core::RemotePlugin>> {
        self.remotes(self.hosting.refused())
    }
}

struct Remote {
    plugin: Arc<Plugin>,
    hosting: Arc<dyn Hosting>,
}

type Question = (String, String, Asking);

/// Answers that several questions in a row ask for.
struct Answers<T>(Mutex<HashMap<Question, (Instant, T)>>);

impl<T: Clone> Answers<T> {
    fn new() -> Self {
        Answers(Mutex::new(HashMap::new()))
    }

    fn get(&self, question: &Question) -> Option<T> {
        let answers = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (at, answer) = answers.get(question)?;
        (at.elapsed() < REUSE).then(|| answer.clone())
    }

    fn keep(&self, question: Question, answer: T) {
        let mut answers = self.0.lock().unwrap_or_else(|e| e.into_inner());
        answers.retain(|_, (at, _)| at.elapsed() < REUSE);
        answers.insert(question, (Instant::now(), answer));
    }

    fn forget(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

static HANDLED: LazyLock<Answers<bool>> = LazyLock::new(Answers::new);
static ACCOUNTS: LazyLock<Answers<core::Account>> = LazyLock::new(Answers::new);

/// A command may have changed who is signed in.
pub(crate) fn forget_answers() {
    HANDLED.forget();
    ACCOUNTS.forget();
}

impl Remote {
    fn question(&self, url: &str, asking: &Asking) -> Question {
        (self.id().to_string(), url.to_string(), asking.clone())
    }

    fn id(&self) -> &str {
        &self.plugin.manifest().id
    }

    /// The scope of a call whose answer says who a person is.
    fn vouching(&self, scope: Scope) -> Result<Scope, Error> {
        match scope.rights.vouches_identity {
            true => Ok(scope),
            false => Err(Error::NotAllowed(format!(
                "the plugin {} may not say who you are",
                self.plugin.manifest().display
            ))),
        }
    }
}

impl core::RemotePlugin for Remote {
    fn id(&self) -> &str {
        Remote::id(self)
    }

    fn display(&self) -> &str {
        &self.plugin.manifest().display
    }

    fn handles(&self, url: &str, asking: &Asking) -> bool {
        let question = self.question(url, asking);
        if let Some(answer) = HANDLED.get(&question) {
            return answer;
        }
        let entered = || {
            let servers = self.hosting.servers(&self.plugin, asking);
            servers
                .iter()
                .any(|server| same_server(&server.address, url))
        };
        let answer = self.plugin.handles(None, url)
            || entered()
            || self
                .hosting
                .allowed(&self.plugin, asking)
                .is_some_and(|scope| self.plugin.handles(Some(&scope), url));
        HANDLED.keep(question, answer);
        answer
    }

    fn servers(&self, asking: &Asking) -> Vec<core::Server> {
        let scope = self.hosting.allowed(&self.plugin, asking);
        let mut servers: Vec<core::Server> = self
            .hosting
            .servers(&self.plugin, asking)
            .into_iter()
            .map(|server| core::Server {
                name: server.name,
                address: server.address,
            })
            .collect();
        let known = self.plugin.servers(None);
        let signed_in = scope.map(|scope| self.plugin.servers(Some(&scope)));
        for address in known.into_iter().chain(signed_in.into_iter().flatten()) {
            if let Some(name) = new_server(&servers, &address) {
                servers.push(core::Server { name, address });
            }
        }
        servers
    }

    fn accounts(&self, server: &str, asking: &Asking) -> Result<Vec<core::Account>, Error> {
        let scope = self.hosting.scope(&self.plugin, asking)?;
        let grant = self.plugin.grant_for(&scope, server);
        let server = server.to_string();
        let accounts = self.plugin.remote_call(grant, QUESTION, move |r, s| {
            Box::pin(async move { r.joy_remote_remote().call_accounts(s, &server).await })
        })??;
        Ok(accounts.into_iter().map(Into::into).collect())
    }

    fn credential(
        &self,
        url: &str,
        access: core::Access,
        renew: bool,
        asking: &Asking,
    ) -> Result<core::Credential, core::Refusal> {
        if !is_safe(url) {
            return Err(core::Refusal {
                reason: "unavailable".into(),
                message: "joy sends no sign-in over an unencrypted connection".into(),
                next_step: Some("give the remote an https address".into()),
                ttl_s: 0,
            });
        }
        let scope = self.hosting.scope(&self.plugin, asking).map_err(refusal)?;
        let grant = self.plugin.grant_for(&scope, url);
        let (url, access) = (url.to_string(), access.into());
        let answer = self.plugin.remote_call(grant, QUESTION, move |r, s| {
            Box::pin(async move {
                r.joy_remote_remote()
                    .call_get_credential(s, &url, access, renew)
                    .await
            })
        });
        match answer.map_err(refusal)? {
            Ok(credential) => Ok(core::Credential {
                username: credential.username,
                secret: credential.secret,
                proven: credential.proven,
                ttl_s: credential.ttl_s,
            }),
            Err(refused) => Err(core::Refusal {
                reason: refused.reason,
                message: refused.message,
                next_step: refused.next_step,
                ttl_s: refused.ttl_s,
            }),
        }
    }

    fn web_url(&self, url: &str, asking: &Asking) -> Option<String> {
        let scope = self.hosting.scope(&self.plugin, asking).ok()?;
        let grant = self.plugin.grant_for(&scope, url);
        let url = url.to_string();
        self.plugin
            .remote_call(grant, QUESTION, move |r, s| {
                Box::pin(async move { r.joy_remote_remote().call_web_url(s, &url).await })
            })
            .ok()
            .flatten()
    }

    fn account(&self, url: &str, asking: &Asking) -> Result<core::Account, Error> {
        let scope = self.vouching(self.hosting.scope(&self.plugin, asking)?)?;
        let question = self.question(url, asking);
        if let Some(account) = ACCOUNTS.get(&question) {
            return Ok(account);
        }
        let grant = self.plugin.grant_for(&scope, url);
        let url = url.to_string();
        let account: core::Account = self
            .plugin
            .remote_call(grant, QUESTION, move |r, s| {
                Box::pin(async move { r.joy_remote_remote().call_get_account(s, &url).await })
            })??
            .into();
        ACCOUNTS.keep(question, account.clone());
        Ok(account)
    }

    fn own_keys(&self, url: &str, member_keys: &[String], asking: &Asking) -> Vec<String> {
        let scope = self
            .hosting
            .scope(&self.plugin, asking)
            .and_then(|scope| self.vouching(scope));
        let Ok(scope) = scope else {
            return Vec::new();
        };
        let grant = self.plugin.grant_for(&scope, url);
        let (url, asked) = (url.to_string(), member_keys.to_vec());
        let own = self.plugin.remote_call(grant, QUESTION, move |r, s| {
            Box::pin(async move { r.joy_remote_remote().call_own_keys(s, &url, &asked).await })
        });
        let mut own = own.unwrap_or_default();
        own.retain(|key| member_keys.contains(key));
        own
    }

    fn recognise_address(&self, address: &str, asking: &Asking) -> Option<String> {
        let scope = self.hosting.allowed(&self.plugin, asking)?;
        let scope = self.vouching(scope).ok()?;
        let grant = self.plugin.grant_for(&scope, "");
        let address = address.to_string();
        self.plugin
            .remote_call(grant, QUESTION, move |r, s| {
                Box::pin(async move {
                    r.joy_remote_remote()
                        .call_recognise_address(s, &address)
                        .await
                })
            })
            .ok()
            .flatten()
    }

    fn publish_release(
        &self,
        url: &str,
        release: &core::Release,
        asking: &Asking,
    ) -> Result<Option<String>, Error> {
        let scope = self.hosting.scope(&self.plugin, asking)?;
        let grant = self.plugin.grant_for(&scope, url);
        let url = url.to_string();
        let release = wit::Release {
            tag: release.tag.clone(),
            title: release.title.clone(),
            notes: release.notes.clone(),
        };
        Ok(self.plugin.remote_call(grant, WORK, move |r, s| {
            Box::pin(async move {
                r.joy_remote_remote()
                    .call_publish_release(s, &url, &release)
                    .await
            })
        })??)
    }

    fn repositories(&self) -> Option<&dyn core::Repositories> {
        self.plugin
            .parts()
            .repositories
            .then_some(self as &dyn core::Repositories)
    }
}

fn same_server(address: &str, url: &str) -> bool {
    match (Address::parse(address), Address::parse(url)) {
        (Some(one), Some(other)) => one.is(&other),
        _ => false,
    }
}

impl core::Repositories for Remote {
    fn inspect(&self, url: &str, asking: &Asking) -> Result<core::Details, Error> {
        let scope = self.hosting.scope(&self.plugin, asking)?;
        let grant = self.plugin.grant_for(&scope, url);
        let url = url.to_string();
        let details = self
            .plugin
            .repositories_call(grant, QUESTION, move |r, s| {
                Box::pin(async move {
                    r.joy_repositories_repositories()
                        .call_inspect(s, &url)
                        .await
                })
            })??;
        Ok(core::Details {
            visible: details.visible,
            writable: details.writable,
            default_branch: details.default_branch,
            size_bytes: details.size_bytes,
        })
    }

    fn read_file(&self, url: &str, path: &str, asking: &Asking) -> Result<Option<String>, Error> {
        let scope = self.hosting.scope(&self.plugin, asking)?;
        let grant = self.plugin.grant_for(&scope, url);
        let (url, path) = (url.to_string(), path.to_string());
        Ok(self
            .plugin
            .repositories_call(grant, QUESTION, move |r, s| {
                Box::pin(async move {
                    r.joy_repositories_repositories()
                        .call_read_file(s, &url, &path)
                        .await
                })
            })??)
    }

    fn list_files(&self, url: &str, asking: &Asking) -> Result<core::Files, Error> {
        let scope = self.hosting.scope(&self.plugin, asking)?;
        let grant = self.plugin.grant_for(&scope, url);
        let url = url.to_string();
        let (paths, truncated) =
            self.plugin
                .repositories_call(grant, QUESTION, move |r, s| {
                    Box::pin(async move {
                        r.joy_repositories_repositories()
                            .call_list_files(s, &url)
                            .await
                    })
                })??;
        Ok(core::Files { paths, truncated })
    }

    fn protected_branches(&self, url: &str, asking: &Asking) -> Result<Vec<String>, Error> {
        let scope = self.hosting.scope(&self.plugin, asking)?;
        let grant = self.plugin.grant_for(&scope, url);
        let url = url.to_string();
        Ok(self
            .plugin
            .repositories_call(grant, QUESTION, move |r, s| {
                Box::pin(async move {
                    r.joy_repositories_repositories()
                        .call_protected_branches(s, &url)
                        .await
                })
            })??)
    }

    fn may_create(&self, server: &str, asking: &Asking) -> bool {
        let Ok(scope) = self.hosting.scope(&self.plugin, asking) else {
            return false;
        };
        let grant = self.plugin.grant_for(&scope, server);
        let server = server.to_string();
        self.plugin
            .repositories_call(grant, QUESTION, move |r, s| {
                Box::pin(async move {
                    r.joy_repositories_repositories()
                        .call_may_create(s, &server)
                        .await
                })
            })
            .unwrap_or(false)
    }

    fn search(
        &self,
        server: &str,
        query: Option<&str>,
        page: Option<&str>,
        asking: &Asking,
    ) -> Result<core::Page, Error> {
        let scope = self.hosting.scope(&self.plugin, asking)?;
        let grant = self.plugin.grant_for(&scope, server);
        let server = server.to_string();
        let (query, page) = (query.map(str::to_string), page.map(str::to_string));
        let (found, next) = self
            .plugin
            .repositories_call(grant, QUESTION, move |r, s| {
                Box::pin(async move {
                    r.joy_repositories_repositories()
                        .call_search(s, &server, query.as_deref(), page.as_deref())
                        .await
                })
            })??;
        Ok(core::Page {
            repositories: found.into_iter().map(Into::into).collect(),
            next,
        })
    }

    fn create(
        &self,
        server: &str,
        new: &core::NewRepository,
        asking: &Asking,
    ) -> Result<core::Repository, core::CreateRefusal> {
        let scope = self.hosting.scope(&self.plugin, asking)?;
        let grant = self.plugin.grant_for(&scope, server);
        let (server, new) = (server.to_string(), new.clone());
        let created = self.plugin.repositories_call(grant, WORK, move |r, s| {
            Box::pin(async move {
                r.joy_repositories_repositories()
                    .call_create(s, &server, &new.name, new.owner.as_deref(), new.private)
                    .await
            })
        })?;
        match created {
            Ok(repository) => Ok(repository.into()),
            Err(refused) => Err(core::CreateRefusal {
                error: refused.error.into(),
                needed: refused.needed,
                have: refused.have,
                url: refused.url,
            }),
        }
    }
}

/// The name of a server that is not in the list yet.
fn new_server(listed: &[core::Server], address: &str) -> Option<String> {
    let host = Address::parse(address)?.host;
    let known = listed
        .iter()
        .filter_map(|server| Address::parse(&server.address))
        .any(|known| known.host.eq_ignore_ascii_case(&host));
    (!known).then_some(host)
}

fn refusal(error: Error) -> core::Refusal {
    let reason = match &error {
        Error::NotAllowed(_) => "not-allowed",
        Error::Denied(_) | Error::NotFound(_) => "no-access",
        Error::NeedsSignIn(_) => "no-sign-in",
        Error::Unreachable(_) | Error::TooManyRequests(_) => "offline",
        Error::Unavailable(_) => "unavailable",
        Error::Conflict(_) | Error::Invalid(_) | Error::Failed(_) => "failed",
    };
    core::Refusal {
        reason: reason.to_string(),
        message: error.to_string(),
        next_step: None,
        ttl_s: REUSE_REFUSAL_S,
    }
}

impl From<core::Access> for wit::Access {
    fn from(access: core::Access) -> Self {
        match access {
            core::Access::Read => wit::Access::Read,
            core::Access::Write => wit::Access::Write,
            core::Access::Create => wit::Access::Create,
            core::Access::Release => wit::Access::Release,
        }
    }
}

impl From<wit::Account> for core::Account {
    fn from(account: wit::Account) -> Self {
        core::Account {
            id: account.id,
            login: account.login,
            name: account.name,
            addresses: account
                .addresses
                .into_iter()
                .map(|a| core::MailAddress {
                    address: a.address,
                    primary: a.primary,
                    verified: a.verified,
                })
                .collect(),
            held_by: account.held_by,
        }
    }
}

impl From<wit_repositories::Repository> for core::Repository {
    fn from(repository: wit_repositories::Repository) -> Self {
        core::Repository {
            url: repository.url,
            title: repository.title,
            description: repository.description,
            private: repository.private,
            read_only: repository.read_only,
            default_branch: repository.default_branch,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_offered_once_however_it_is_written() {
        let listed = [core::Server {
            name: "Ours".into(),
            address: "https://git.example.com:8443".into(),
        }];
        assert_eq!(new_server(&listed, "https://GIT.example.com"), None);
        assert_eq!(new_server(&listed, ""), None);
        assert_eq!(
            new_server(&listed, "https://example.org").as_deref(),
            Some("example.org")
        );
    }

    #[test]
    fn what_keeps_a_sign_in_is_passed_on_as_the_plugin_says_it() {
        let held_by = |held_by: Option<&str>| {
            core::Account::from(wit::Account {
                id: "1".into(),
                login: "anna".into(),
                name: None,
                addresses: Vec::new(),
                held_by: held_by.map(str::to_string),
            })
            .held_by
        };
        assert_eq!(held_by(Some("gh")).as_deref(), Some("gh"));
        assert_eq!(held_by(None), None);
    }
}
