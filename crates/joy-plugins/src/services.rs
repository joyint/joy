// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a host supplies for one call of a plugin. Every value is already bound
//! to the plugin, the person and the project. The traits are called from any
//! thread and may block; a call whose plugin ran out of time still finishes.

use std::sync::Arc;
use std::time::Duration;

use joy_core::plugins::project::ProjectAccess;
use joy_core::plugins::Error;

pub use crate::bindings::offered::joy::config::config::Server;
pub use crate::bindings::offered::joy::context::context::{Caller, Presence};
pub use crate::bindings::offered::joy::secrets::secrets::Scope as SecretScope;
pub use crate::bindings::offered::joy::storage::storage::Scope as StorageScope;
pub use crate::bindings::offered::joy::ui::ui::Redirect;

/// The plugin's settings.
pub trait Config: Send + Sync {
    /// The value in force, `None` when nobody set one.
    fn get(&self, key: &str) -> Option<String>;
    fn servers(&self) -> Vec<Server>;
}

/// The plugin's own data.
pub trait Storage: Send + Sync {
    fn keys(&self, scope: StorageScope) -> Result<Vec<String>, Error>;
    fn get(&self, scope: StorageScope, key: &str) -> Result<Option<String>, Error>;
    /// `None` removes the key.
    fn set(&self, scope: StorageScope, key: &str, value: Option<&str>) -> Result<(), Error>;
    /// The lock is free again when the answer is dropped. `None` when it was
    /// not free in time. [`StorageScope::User`] needs no project.
    fn lock(
        &self,
        scope: StorageScope,
        key: &str,
        wait: Duration,
    ) -> Option<Box<dyn Send + Sync>>;
}

/// The plugin's credentials, each for one address.
pub trait Secrets: Send + Sync {
    fn get(&self, scope: SecretScope, address: &str, key: &str) -> Result<Option<String>, Error>;
    /// `None` removes the secret.
    fn set(
        &self,
        scope: SecretScope,
        address: &str,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), Error>;
}

/// The person in front of the host.
pub trait Ui: Send + Sync {
    /// One output tree as JSON.
    fn show(&self, nodes: &str);
    /// `None` when nobody answers.
    fn ask(&self, prompt: &str, secret: bool) -> Option<String>;
    fn open_url(&self, url: &str) -> bool;
    /// `None` where a browser cannot come back.
    fn open_redirect(&self) -> Option<Redirect>;
    /// The query the browser came back with.
    fn await_redirect(&self, state: &str, wait: Duration) -> Option<String>;
    fn cancelled(&self) -> bool;
}

/// Nobody is there: nothing is shown and every question stays open.
pub struct Nobody;

impl Ui for Nobody {
    fn show(&self, _: &str) {}
    fn ask(&self, _: &str, _: bool) -> Option<String> {
        None
    }
    fn open_url(&self, _: &str) -> bool {
        false
    }
    fn open_redirect(&self) -> Option<Redirect> {
        None
    }
    fn await_redirect(&self, _: &str, _: Duration) -> Option<String> {
        None
    }
    fn cancelled(&self) -> bool {
        false
    }
}

/// Other programs on the person's machine.
pub trait Exec: Send + Sync {
    /// `command` is the program and its arguments, allowed and filled. Answers
    /// what the program printed; `within` is the time left.
    fn run(
        &self,
        command: &[String],
        stdin: Option<&str>,
        within: Duration,
    ) -> Result<String, Error>;
}

/// Seconds east of UTC where the person is, at a moment in seconds since 1970.
pub type Zone = Arc<dyn Fn(i64) -> i32 + Send + Sync>;

#[derive(Clone)]
pub struct Services {
    pub zone: Zone,
    pub config: Arc<dyn Config>,
    pub storage: Arc<dyn Storage>,
    pub secrets: Arc<dyn Secrets>,
    pub ui: Arc<dyn Ui>,
    /// `None` where no programs run.
    pub exec: Option<Arc<dyn Exec>>,
    /// `None` without an open project.
    pub project: Option<Arc<dyn ProjectAccess>>,
}
