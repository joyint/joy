// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A loaded plugin and the calls joy makes to it. Every call starts the module
//! anew, so nothing stays in its memory between two calls.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use joy_core::plugins::Error;
use wasmtime::component::{Instance, InstancePre};
use wasmtime::Store;

use crate::bindings::{self, offered::joy::types::types::Error as WitError};
use crate::net::Network;
use crate::rights::{Host, Reach, Rights};
use crate::runtime::{runtime, Runtime};
use crate::services::{Caller, Services};
use crate::state::{Grant, State, LARGEST_MEMORY};
use crate::version::{self, Mismatch, Parts};

pub use crate::bindings::plugin::{Argument, BuiltIn, Command, Field, FieldScope, Manifest};
pub use crate::bindings::state::{PluginState, Word};

/// A question that needs nothing from outside the plugin.
const SAID_AT_ONCE: Duration = Duration::from_secs(5);
/// A question of joy.
pub(crate) const QUESTION: Duration = Duration::from_secs(30);
/// Publishing a release, and one round of a plugin's own work.
pub(crate) const WORK: Duration = Duration::from_secs(120);
/// A command a person started.
const COMMAND: Duration = Duration::from_secs(10 * 60);
/// A sign-in, in which a person goes to a browser and back.
const SIGN_IN: Duration = Duration::from_secs(16 * 60);

/// The first setting a project would list per server, which no setting can be.
fn per_server_for_a_project(fields: &[Field]) -> Option<&Field> {
    fields
        .iter()
        .find(|field| field.per_server && field.scope == FieldScope::Project)
}

impl Field {
    /// The value that comes with the plugin for the whole setting (`None`), or
    /// for a known server.
    pub fn built_in_value(&self, address: Option<&str>) -> Option<&str> {
        let same =
            |one: &str, other: &str| one.trim_end_matches('/') == other.trim_end_matches('/');
        self.built_in
            .iter()
            .find(|shipped| match (shipped.address.as_deref(), address) {
                (None, None) => true,
                (Some(one), Some(other)) => same(one, other),
                _ => false,
            })
            .map(|shipped| shipped.value.as_str())
    }

    /// Whether the value says where requests to a listed server go.
    pub fn is_address(&self) -> bool {
        self.kind == "address" && self.per_server
    }
}

/// Why a file is not loaded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    #[error(transparent)]
    Mismatch(#[from] Mismatch),
    #[error("the plugin cannot be loaded: {0}")]
    Broken(String),
}

/// What one call is made for and with.
#[derive(Clone)]
pub struct Scope {
    /// What the person allowed.
    pub rights: Rights,
    pub caller: Caller,
    /// The addresses of the open project's remotes.
    pub remotes: Vec<String>,
    /// Environment variables; those the rights do not name are left out.
    pub env: Vec<(String, String)>,
    pub services: Services,
    pub network: Arc<Network>,
}

/// One plugin, ready to be called.
pub struct Plugin {
    manifest: Manifest,
    parts: Parts,
    module: InstancePre<State>,
    addresses: OnceLock<Option<Vec<String>>>,
    declared: OnceLock<Vec<Field>>,
}

type Answer<'a, T> = Pin<Box<dyn Future<Output = wasmtime::Result<T>> + Send + 'a>>;

impl Plugin {
    /// Loads a module and asks it who it is, without any rights.
    pub fn load(bytes: &[u8]) -> Result<Plugin, LoadError> {
        let broken = |e: wasmtime::Error| LoadError::Broken(format!("{e:#}"));
        let runtime = runtime().map_err(LoadError::Broken)?;
        let parts = version::parts_of(bytes)?;
        let component = crate::cache::component(runtime, bytes).map_err(broken)?;
        let module = runtime.linker.instantiate_pre(&component).map_err(broken)?;
        let manifest = call(runtime, &module, Grant::nothing(), SAID_AT_ONCE, |s, i| {
            Box::pin(async move {
                let plugin = bindings::plugin::Plugin::new(&mut *s, &i)?;
                plugin.joy_plugin_plugin().call_describe(s).await
            })
        })
        .map_err(|e| LoadError::Broken(e.to_string()))?;
        if !joy_core::plugins::files::valid_id(&manifest.id) {
            return Err(LoadError::Broken(format!(
                "{:?} is no plugin id",
                manifest.id
            )));
        }
        Ok(Plugin {
            manifest,
            parts,
            module,
            addresses: OnceLock::new(),
            declared: OnceLock::new(),
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn parts(&self) -> Parts {
        self.parts
    }

    /// The commands a person can start. The plugin answers without any rights.
    pub fn commands(&self) -> Result<Vec<Command>, Error> {
        self.plugin_call(Grant::nothing(), SAID_AT_ONCE, |p, s| {
            Box::pin(async move { p.joy_plugin_plugin().call_commands(s).await })
        })
    }

    /// The settings a person can change. The plugin answers without any rights.
    /// A module that declares a setting per server for the project is refused.
    pub fn settings(&self) -> Result<Vec<Field>, Error> {
        if let Some(declared) = self.declared.get() {
            return Ok(declared.clone());
        }
        let declared = self.plugin_call(Grant::nothing(), SAID_AT_ONCE, |p, s| {
            Box::pin(async move { p.joy_plugin_plugin().call_settings(s).await })
        })?;
        if let Some(wrong) = per_server_for_a_project(&declared) {
            return Err(Error::Failed(format!(
                "the plugin {} declares {} per server for the project; only a global setting can be",
                self.manifest.display, wrong.key
            )));
        }
        Ok(self.declared.get_or_init(|| declared).clone())
    }

    /// The settings of a server that are addresses as well; `None` when the
    /// plugin does not say.
    pub(crate) fn addresses(&self) -> Option<&[String]> {
        let addresses = self.addresses.get_or_init(|| {
            let settings = self.settings().map_err(|error| {
                tracing::warn!(plugin = %self.manifest.id, %error, "names no settings");
            });
            let addresses = settings.ok()?.into_iter().filter(Field::is_address);
            Some(addresses.map(|one| one.key).collect())
        });
        addresses.as_deref()
    }

    /// The values to choose from for a setting or an argument, with their
    /// labels.
    pub fn choices(
        &self,
        scope: &Scope,
        key: &str,
        query: Option<&str>,
    ) -> Result<Vec<(String, String)>, Error> {
        let (key, query) = (key.to_string(), query.map(str::to_string));
        flat(
            self.plugin_call(self.grant(scope, &[]), QUESTION, move |p, s| {
                Box::pin(async move {
                    p.joy_plugin_plugin()
                        .call_choices(s, &key, query.as_deref())
                        .await
                })
            }),
        )
    }

    /// Who is signed in through a plugin that answers nothing about remotes: ids
    /// and labels. Such a plugin offers them as the choices of `account`, the
    /// argument of `login` and `logout`.
    pub fn accounts(&self, scope: &Scope) -> Result<Vec<(String, String)>, Error> {
        self.choices(scope, "account", None)
    }

    /// Whether the plugin accepts a value. Storing it is the caller's.
    pub fn check(&self, scope: &Scope, key: &str, value: &str) -> Result<(), Error> {
        let (key, value) = (key.to_string(), value.to_string());
        let given = [(key.clone(), value.clone())];
        flat(
            self.plugin_call(self.grant(scope, &given), QUESTION, move |p, s| {
                Box::pin(async move { p.joy_plugin_plugin().call_check(s, &key, &value).await })
            }),
        )
    }

    /// Runs one of the plugin's commands and answers its output tree as JSON.
    pub fn run(
        &self,
        scope: &Scope,
        command: &str,
        args: &[(String, String)],
    ) -> Result<String, Error> {
        let limit = match command {
            "login" => SIGN_IN,
            _ => COMMAND,
        };
        let (command, args) = (command.to_string(), args.to_vec());
        let answer = self.plugin_call(self.grant(scope, &args), limit, move |p, s| {
            Box::pin(async move { p.joy_plugin_plugin().call_run(s, &command, &args).await })
        });
        crate::adapter::forget_answers();
        flat(answer)
    }

    /// Lets the plugin look whether it has something to do. The caller makes
    /// sure that the last call has ended.
    pub fn wake(&self, scope: &Scope) -> Result<(), Error> {
        if !self.parts.wake {
            return Ok(());
        }
        flat(self.call(self.grant(scope, &[]), WORK, |s, i| {
            Box::pin(async move {
                let wake = bindings::wake::Wake::new(&mut *s, &i)?;
                wake.joy_wake_wake().call_wake(s).await
            })
        }))
    }

    /// The keys of the settings that come with a value from the plugin's maker
    /// and have none where `config` gives no built-in value: the ones an
    /// operator has to set.
    pub fn missing_setup(&self, config: &dyn crate::services::Config) -> Vec<String> {
        let fields = self.settings().unwrap_or_default();
        let servers = config.servers();
        let has = |key: &str, address: &str| {
            servers
                .iter()
                .find(|server| {
                    server.address.trim_end_matches('/') == address.trim_end_matches('/')
                })
                .and_then(|server| server.values.iter().find(|(name, _)| name == key))
                .is_some_and(|(_, value)| !value.is_empty())
        };
        fields
            .into_iter()
            .filter(|field| {
                field.built_in.iter().any(|shipped| match &shipped.address {
                    None => config.get(&field.key).is_none(),
                    Some(address) => !has(&field.key, address),
                })
            })
            .map(|field| field.key)
            .collect()
    }

    /// How the plugin stands for the open project. `None` for a plugin that says
    /// nothing about it. Where a value of the plugin's maker is missing and does
    /// not count here, joy answers `needs-setup` itself. A plugin that fails or
    /// is too slow is `unknown`, never the last answer.
    pub fn state(&self, scope: &Scope) -> Option<PluginState> {
        if !self
            .missing_setup(scope.services.config.as_ref())
            .is_empty()
        {
            return Some(PluginState {
                word: Word::NeedsSetup,
                sentence: format!(
                    "An administrator has to set up {} first.",
                    self.manifest.display
                ),
                nodes: None,
                command: None,
            });
        }
        if !self.parts.state {
            return None;
        }
        let answer = flat(self.call(self.grant(scope, &[]), SAID_AT_ONCE, |s, i| {
            Box::pin(async move {
                let state = bindings::state::State::new(&mut *s, &i)?;
                state.joy_state_state().call_check(s).await
            })
        }));
        Some(answer.unwrap_or_else(|error| {
            tracing::debug!(plugin = %self.manifest.id, %error, "no state");
            PluginState {
                word: Word::Unknown,
                sentence: format!("Could not check {}.", self.manifest.display),
                nodes: None,
                command: None,
            }
        }))
    }

    /// Whether the plugin handles the server behind `url`. Without `scope` it
    /// answers for the servers it knows.
    pub(crate) fn handles(&self, scope: Option<&Scope>, url: &str) -> bool {
        let grant = match scope {
            Some(scope) => self.grant_for(scope, url),
            None => Grant::nothing(),
        };
        let asked = url.to_string();
        self.remote_call(grant, QUESTION, move |r, s| {
            Box::pin(async move { r.joy_remote_remote().call_handles(s, &asked).await })
        })
        .unwrap_or_else(|error| {
            tracing::debug!(plugin = %self.manifest.id, %error, "not asked about a server");
            false
        })
    }

    /// Without `scope` only the servers the plugin always knows.
    pub(crate) fn servers(&self, scope: Option<&Scope>) -> Vec<String> {
        let grant = scope.map_or_else(Grant::nothing, |scope| self.grant_for(scope, ""));
        self.remote_call(grant, QUESTION, |r, s| {
            Box::pin(async move { r.joy_remote_remote().call_servers(s).await })
        })
        .unwrap_or_else(|error| {
            tracing::debug!(plugin = %self.manifest.id, %error, "names no servers");
            Vec::new()
        })
    }

    pub(crate) fn remote_call<T: Send + 'static>(
        &self,
        grant: Grant,
        limit: Duration,
        ask: impl for<'a> FnOnce(&'a bindings::remote::Remote, &'a mut Store<State>) -> Answer<'a, T>
            + Send
            + 'static,
    ) -> Result<T, Error> {
        if !self.parts.remote {
            return Err(self.cannot());
        }
        self.call(grant, limit, |s, i| {
            Box::pin(async move {
                let remote = bindings::remote::Remote::new(&mut *s, &i)?;
                ask(&remote, s).await
            })
        })
    }

    pub(crate) fn repositories_call<T: Send + 'static>(
        &self,
        grant: Grant,
        limit: Duration,
        ask: impl for<'a> FnOnce(
                &'a bindings::repositories::Repositories,
                &'a mut Store<State>,
            ) -> Answer<'a, T>
            + Send
            + 'static,
    ) -> Result<T, Error> {
        if !self.parts.repositories {
            return Err(self.cannot());
        }
        self.call(grant, limit, |s, i| {
            Box::pin(async move {
                let repositories = bindings::repositories::Repositories::new(&mut *s, &i)?;
                ask(&repositories, s).await
            })
        })
    }

    fn plugin_call<T: Send + 'static>(
        &self,
        grant: Grant,
        limit: Duration,
        ask: impl for<'a> FnOnce(&'a bindings::plugin::Plugin, &'a mut Store<State>) -> Answer<'a, T>
            + Send
            + 'static,
    ) -> Result<T, Error> {
        self.call(grant, limit, |s, i| {
            Box::pin(async move {
                let plugin = bindings::plugin::Plugin::new(&mut *s, &i)?;
                ask(&plugin, s).await
            })
        })
    }

    fn call<T: Send + 'static>(
        &self,
        grant: Grant,
        limit: Duration,
        ask: impl for<'a> FnOnce(&'a mut Store<State>, Instance) -> Answer<'a, T> + Send + 'static,
    ) -> Result<T, Error> {
        joy_core::host::warn_if_window_thread("plugin call");
        let runtime = runtime().map_err(Error::Failed)?;
        call(runtime, &self.module, grant, limit, ask)
            .map_err(|e| Error::Failed(format!("the plugin {} {e}", self.manifest.display)))
    }

    fn cannot(&self) -> Error {
        Error::Unavailable(format!(
            "the plugin {} cannot do this",
            self.manifest.display
        ))
    }

    /// What a question about one server reaches: that server, the plugin's fixed
    /// ones and the ones in its settings.
    pub(crate) fn grant_for(&self, scope: &Scope, url: &str) -> Grant {
        let mut grant = self.granted(scope, &[]);
        if scope
            .rights
            .hosts
            .iter()
            .any(|h| matches!(h, Host::Remotes))
        {
            grant.reach.open(url);
        }
        grant
    }

    /// What the plugin's own commands reach: its fixed servers, the project's
    /// remotes it handles, and the servers in its settings or in `given`.
    fn grant(&self, scope: &Scope, given: &[(String, String)]) -> Grant {
        let mut grant = self.granted(scope, given);
        let remotes = scope
            .rights
            .hosts
            .iter()
            .any(|h| matches!(h, Host::Remotes));
        if remotes && self.parts.remote {
            for url in &scope.remotes {
                if self.handles(None, url) || self.handles(Some(scope), url) {
                    grant.reach.open(url);
                }
            }
        }
        grant
    }

    fn granted(&self, scope: &Scope, given: &[(String, String)]) -> Grant {
        let rights = &scope.rights;
        let mut reach = Reach::names(rights);
        let keys = rights.hosts.iter().filter_map(|host| match host {
            Host::Setting(key) => Some(key.as_str()),
            _ => None,
        });
        let mut from_settings = false;
        for key in keys {
            from_settings = true;
            let set = scope.services.config.get(key);
            let given = given.iter().filter(|(name, _)| name == key);
            set.iter()
                .chain(given.map(|(_, value)| value))
                .for_each(|address| reach.open(address));
        }
        if from_settings {
            for server in scope.services.config.servers() {
                reach.open(&server.address);
                for (key, value) in &server.values {
                    if self.addresses().is_some_and(|all| all.contains(key)) {
                        reach.open(value);
                    }
                }
            }
        }
        let env = scope
            .env
            .iter()
            .filter(|(name, _)| rights.env.contains(name));
        Grant {
            caller: scope.caller.clone(),
            remotes: scope.remotes.clone(),
            items: rights.items,
            commands: rights.commands.clone(),
            env: env.cloned().collect(),
            reach,
            services: Some(scope.services.clone()),
            network: Some(scope.network.clone()),
        }
    }
}

/// How a call ended without an answer, as the rest of a sentence.
#[derive(Debug, thiserror::Error)]
enum Ended {
    #[error("did not answer in time")]
    Late,
    #[error("stopped with an error")]
    Stopped,
    #[error("used more than {} MB of memory", LARGEST_MEMORY / 1024 / 1024)]
    TooMuchMemory,
}

fn call<T: Send + 'static>(
    runtime: &'static Runtime,
    module: &InstancePre<State>,
    grant: Grant,
    limit: Duration,
    ask: impl for<'a> FnOnce(&'a mut Store<State>, Instance) -> Answer<'a, T> + Send + 'static,
) -> Result<T, Ended> {
    let module = module.clone();
    let answer = runtime.wait(limit, async move {
        let mut store = Store::new(&runtime.engine, State::new(grant, limit));
        store.epoch_deadline_async_yield_and_update(1);
        store.set_epoch_deadline(1);
        store.limiter(|state| state.memory());
        let answer = match module.instantiate_async(&mut store).await {
            Ok(instance) => ask(&mut store, instance).await,
            Err(error) => Err(error),
        };
        answer.map_err(|error| {
            tracing::warn!(error = %format!("{error:#}"), "a plugin stopped");
            tracing::debug!(log = %store.data().log(), "what the plugin wrote");
            match store.data().memory_exceeded() {
                true => Ended::TooMuchMemory,
                false => Ended::Stopped,
            }
        })
    });
    answer.unwrap_or(Err(Ended::Late))
}

fn flat<T>(answer: Result<Result<T, WitError>, Error>) -> Result<T, Error> {
    answer?.map_err(Error::from)
}

#[cfg(all(test, feature = "keychain"))]
mod tests;
