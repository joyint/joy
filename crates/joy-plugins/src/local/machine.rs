// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Plugins on a person's own machine: which one applies, whether the person
//! allowed it, and what a call of it may use.

use std::path::Path;
use std::sync::{Arc, Mutex};

use joy_core::auth::issue::{self, Operator};
use joy_core::auth::{self, IdentityKeypair};
use joy_core::error::JoyError;
use joy_core::host::HostKind;
use joy_core::identity;
use joy_core::plugins::project::ProjectAccess;
use joy_core::plugins::project_access::CheckoutAccess;
use joy_core::plugins::remote::Asking;
use joy_core::plugins::Error;
use joy_core::store;

use super::{zone, Files, Found, Holder, Keychain, Library, Permissions, Programs, Standing};
use crate::rights::writes_items;
use crate::services::{
    Caller, Config as _, Nobody, Presence, SecretScope, Secrets, Server, Services, Ui,
};
use crate::version::Mismatch;
use crate::{Hosting, Manifest, Network, Plugin, Scope};

/// Where a person's delegation to a plugin is kept.
const DELEGATION: &str = "delegation";

/// The person at this machine, as the CLI or the app reaches them.
pub trait Person: Send + Sync {
    fn ui(&self) -> Arc<dyn Ui>;

    /// Shows what the plugin wants and answers whether the person allows it,
    /// `None` when the question went unanswered. Called only where a person
    /// can answer.
    fn allows(&self, found: &Found, manifest: &Manifest) -> Option<bool>;

    /// The plugin was needed and nobody could be asked to allow it.
    fn is_missed(&self, _manifest: &Manifest) {}

    /// The person's open identity in the project at `root`. `host` says whether
    /// they can be asked for their passphrase.
    fn unlock(&self, root: &Path, host: HostKind) -> Result<Unlocked, Error>;
}

pub struct Unlocked {
    pub member_key: String,
    pub keypair: IdentityKeypair,
    pub seed: [u8; 32],
}

/// A plugin and the file it came from.
#[derive(Clone)]
pub struct Chosen {
    pub found: Found,
    pub plugin: Arc<Plugin>,
}

pub struct Machine {
    library: Library,
    permissions: Permissions,
    person: Arc<dyn Person>,
    network: Arc<Network>,
    asking: Mutex<()>,
}

impl Machine {
    pub fn new(
        library: Library,
        person: Arc<dyn Person>,
        network: Arc<Network>,
    ) -> Result<Machine, Error> {
        Ok(Machine {
            library,
            permissions: Permissions::new()?,
            person,
            network,
            asking: Mutex::new(()),
        })
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    pub fn permissions(&self) -> &Permissions {
        &self.permissions
    }

    /// The plugin that applies for `id`, before anybody is asked: the first one
    /// that loads and was not refused.
    pub fn first(&self, id: &str) -> Result<Chosen, Error> {
        self.choose(id, |found, plugin| {
            let standing = self
                .permissions
                .standing(found, &plugin.manifest().rights)?;
            Ok(standing != Standing::Refused)
        })
    }

    /// The plugin that applies for `id` and is allowed. Where the person can
    /// answer, they are asked now.
    pub fn allowed_one(&self, id: &str, host: HostKind) -> Result<Chosen, Error> {
        self.choose(id, |found, plugin| {
            match self.decide(found, plugin, host)? {
                Standing::Allowed => Ok(true),
                Standing::Refused => Ok(false),
                Standing::Open => Err(not_allowed_yet(plugin.manifest())),
            }
        })
    }

    fn choose(
        &self,
        id: &str,
        mut applies: impl FnMut(&Found, &Plugin) -> Result<bool, Error>,
    ) -> Result<Chosen, Error> {
        let mut reason = None;
        for found in self.library.find(id) {
            let plugin = match found.load() {
                Ok(plugin) => plugin,
                Err(error) => {
                    reason
                        .get_or_insert(Error::Unavailable(format!("{id} is not loaded: {error}")));
                    continue;
                }
            };
            if applies(&found, &plugin)? {
                return Ok(Chosen { found, plugin });
            }
            reason = Some(refused(plugin.manifest()));
        }
        Err(reason.unwrap_or_else(|| Error::NotFound(format!("there is no plugin {id}"))))
    }

    fn decide(&self, found: &Found, plugin: &Plugin, host: HostKind) -> Result<Standing, Error> {
        let manifest = plugin.manifest();
        let standing = || self.permissions.standing(found, &manifest.rights);
        let now = standing()?;
        if now != Standing::Open || !host.may_ask() || for_an_ai(host) {
            return Ok(now);
        }
        let _one_at_a_time = self.asking.lock().unwrap_or_else(|e| e.into_inner());
        let now = standing()?;
        if now != Standing::Open {
            return Ok(now);
        }
        let Some(allowed) = self.person.allows(found, manifest) else {
            return Ok(Standing::Open);
        };
        self.permissions.answer(found, &manifest.rights, allowed)?;
        Ok(match allowed {
            true => Standing::Allowed,
            false => Standing::Refused,
        })
    }

    /// What a call the person or joy's app starts may use. With `acts` the
    /// plugin works in the open project, which one that changes items does as a
    /// member; signing in and questions about settings go without.
    pub fn call(&self, chosen: &Chosen, asking: &Asking, acts: bool) -> Result<Scope, Error> {
        let mut scope = self.scope_of(chosen, asking)?;
        let Some(root) = project_at(asking) else {
            return Ok(scope);
        };
        let caller = identity::resolve_identity(root).map_err(failed)?;
        scope.caller.member = Some(caller.person().id().to_string()).filter(|id| !id.is_empty());
        let id = &chosen.plugin.manifest().id;
        if acts && writes_items(&scope.rights) && is_member(root, id) {
            scope.services.project = Some(self.as_member(id, root, asking.host, caller)?);
        }
        Ok(scope)
    }

    /// The project for a plugin that is a member of it, acting for the person.
    fn as_member(
        &self,
        id: &str,
        root: &Path,
        host: HostKind,
        caller: identity::Identity,
    ) -> Result<Arc<dyn ProjectAccess>, Error> {
        let project = store::load_project(root).map_err(failed)?;
        auth::plugin::active(&project, id).map_err(Error::NotAllowed)?;
        let person = identity::acting_human_key(root).map_err(failed)?;
        let by_ai = caller.delegated_by.is_some() || for_an_ai(host);
        let kept = Keychain::new(id, &Holder::Joy, Some(root))?;
        let acting = kept
            .get(SecretScope::UserInProject, &person, DELEGATION)?
            .and_then(|token| auth::plugin::identity(&project, id, &token).ok())
            .filter(|acting| acting.person().id() == person);
        let acting = match acting {
            Some(acting) => acting,
            None if by_ai => {
                return Err(Error::NotAllowed(format!(
                    "{id} may not write for its person yet; they run one of its commands \
                     themselves once"
                )))
            }
            None => {
                let open = self.person.unlock(root, host)?;
                let operator = Operator {
                    member_key: &open.member_key,
                    keypair: &open.keypair,
                    seed: &open.seed,
                };
                let token = issue::plugin_token(root, operator, id).map_err(failed)?;
                kept.set(
                    SecretScope::UserInProject,
                    &open.member_key,
                    DELEGATION,
                    Some(&token),
                )?;
                let project = store::load_project(root).map_err(failed)?;
                auth::plugin::identity(&project, id, &token).map_err(failed)?
            }
        };
        let access = CheckoutAccess::new(root, acting);
        Ok(match by_ai {
            true => Arc::new(access.called_by(caller)),
            false => Arc::new(access),
        })
    }

    /// Forgets the person's delegation to the plugin on this machine.
    pub fn forget_delegation(&self, id: &str, root: &Path) -> Result<(), Error> {
        let person = identity::acting_human_key(root).map_err(failed)?;
        Keychain::new(id, &Holder::Joy, Some(root))?.set(
            SecretScope::UserInProject,
            &person,
            DELEGATION,
            None,
        )
    }

    /// Everything but the member, whom joy may still be finding out.
    fn scope_of(&self, chosen: &Chosen, asking: &Asking) -> Result<Scope, Error> {
        let manifest = chosen.plugin.manifest();
        let root = project_at(asking);
        let secrets = Keychain::new(&manifest.id, &chosen.found.holder(), root)?;
        let files = Arc::new(Files::of(&chosen.plugin, root)?);
        let env = manifest.rights.env.iter();
        let remotes = asking
            .root
            .iter()
            .flat_map(|root| joy_core::vcs::forge::remotes(root));
        Ok(Scope {
            rights: manifest.rights.clone(),
            caller: Caller {
                member: None,
                account: asking.account.clone(),
                presence: match asking.host {
                    HostKind::Interactive => Presence::Person,
                    HostKind::Background => Presence::Background,
                    HostKind::Delegated => Presence::Ai,
                },
            },
            remotes: remotes
                .map(|(_, url)| joy_core::vcs::ssh_config::dialled_url(&url))
                .collect(),
            env: env
                .filter_map(|name| Some((name.clone(), std::env::var(name).ok()?)))
                .collect(),
            services: Services {
                zone: zone(),
                config: files.clone(),
                storage: files,
                secrets: match for_an_ai(asking.host) {
                    true => Arc::new(secrets.read_only()),
                    false => Arc::new(secrets),
                },
                ui: match asking.host.may_ask() {
                    true => self.person.ui(),
                    false => Arc::new(Nobody),
                },
                exec: Some(Arc::new(Programs)),
                project: root
                    .map(|root| Arc::new(CheckoutAccess::reading(root)) as Arc<dyn ProjectAccess>),
            },
            network: self.network.clone(),
        })
    }

    /// The plugins for remotes.
    fn remote_ids(&self) -> Vec<String> {
        let mut ids = self.library.ids();
        ids.retain(|id| {
            let found = self.library.find(id);
            found
                .iter()
                .any(|one| one.parts().is_ok_and(|parts| parts.remote))
        });
        ids
    }

    /// The file `plugin` was loaded from.
    fn chosen(&self, plugin: &Plugin) -> Option<Chosen> {
        self.library
            .find(&plugin.manifest().id)
            .into_iter()
            .find_map(|found| {
                let loaded = found.load().ok()?;
                std::ptr::eq(Arc::as_ptr(&loaded), plugin).then_some(Chosen {
                    found,
                    plugin: loaded,
                })
            })
    }

    /// The plugins among `ids` that are here and that this joy cannot load, with
    /// what has to be updated.
    pub fn unfit(&self, ids: &[String]) -> Vec<(String, Mismatch)> {
        ids.iter()
            .filter_map(|id| {
                let parts: Vec<_> = self.library.find(id).iter().map(Found::parts).collect();
                match parts.iter().any(Result::is_ok) {
                    true => None,
                    false => Some((id.clone(), parts.into_iter().next()?.err()?)),
                }
            })
            .collect()
    }
}

impl Hosting for Machine {
    fn plugins(&self) -> Vec<Arc<Plugin>> {
        let ids = self.remote_ids();
        ids.iter()
            .filter_map(|id| Some(self.first(id).ok()?.plugin))
            .collect()
    }

    fn refused(&self) -> Vec<Arc<Plugin>> {
        let ids = self.remote_ids();
        ids.iter()
            .filter(|id| matches!(self.first(id), Err(Error::NotAllowed(_))))
            .filter_map(|id| self.library.find(id).iter().find_map(|one| one.load().ok()))
            .collect()
    }

    fn allowed(&self, plugin: &Plugin, asking: &Asking) -> Option<Scope> {
        let chosen = self.chosen(plugin)?;
        let standing = self
            .permissions
            .standing(&chosen.found, &plugin.manifest().rights);
        match standing {
            Ok(Standing::Allowed) => self.scope_of(&chosen, asking).ok(),
            _ => None,
        }
    }

    fn servers(&self, plugin: &Plugin, asking: &Asking) -> Vec<Server> {
        self.chosen(plugin)
            .and_then(|chosen| Files::of(&chosen.plugin, project_at(asking)).ok())
            .map(|files| files.servers())
            .unwrap_or_default()
    }

    fn scope(&self, plugin: &Plugin, asking: &Asking) -> Result<Scope, Error> {
        let chosen = self.chosen(plugin).ok_or_else(|| {
            Error::NotFound(format!("there is no plugin {}", plugin.manifest().id))
        })?;
        match self.decide(&chosen.found, plugin, asking.host)? {
            Standing::Allowed => self.scope_of(&chosen, asking),
            Standing::Refused => Err(refused(plugin.manifest())),
            Standing::Open => {
                self.person.is_missed(plugin.manifest());
                Err(not_allowed_yet(plugin.manifest()))
            }
        }
    }
}

/// Whether the plugin is a member of the project; without that it reads only.
fn is_member(root: &Path, id: &str) -> bool {
    store::load_project(root)
        .is_ok_and(|project| auth::plugin::plugins(&project).contains(&id.to_string()))
}

fn for_an_ai(host: HostKind) -> bool {
    host == HostKind::Delegated || identity::carries_ai_session()
}

/// The checkout when it holds a joy project.
fn project_at(asking: &Asking) -> Option<&Path> {
    asking
        .root
        .as_deref()
        .filter(|root| store::joy_dir(root).join(store::PROJECT_FILE).is_file())
}

fn refused(manifest: &Manifest) -> Error {
    Error::refused(&manifest.display, &manifest.id)
}

fn not_allowed_yet(manifest: &Manifest) -> Error {
    Error::NotAllowed(format!(
        "the plugin {} needs a permission first; a person runs `joy plugins enable {}`",
        manifest.display, manifest.id
    ))
}

fn failed(error: JoyError) -> Error {
    Error::Failed(error.to_string())
}
