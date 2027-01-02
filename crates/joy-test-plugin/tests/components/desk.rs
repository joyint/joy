// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A person at a machine: they allow every plugin, enter a token when asked and
//! agree in the browser.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use joy_core::host::HostKind;
use joy_core::plugins::files::{Layer, PluginFiles, Server};
use joy_core::plugins::remote::{Asking, RemotePlugin, RemotePlugins};
use joy_core::plugins::Error;
use joy_plugins::local::{Found, Library, Machine, Person, Places, Unlocked};
use joy_plugins::services::{Redirect, Ui};
use joy_plugins::{Manifest, Network, Policy, Remotes};

const STATE: &str = "state-1";

#[derive(Default)]
pub struct Anna {
    /// What she enters when asked.
    pub token: Mutex<Option<String>>,
    pub shown: Mutex<Vec<String>>,
    pub opened: Mutex<Vec<String>>,
}

impl Ui for Anna {
    fn show(&self, nodes: &str) {
        self.shown.lock().unwrap().push(nodes.to_string());
    }

    fn ask(&self, _: &str, secret: bool) -> Option<String> {
        assert!(secret, "a token is never echoed");
        self.token.lock().unwrap().clone()
    }

    fn open_url(&self, url: &str) -> bool {
        self.opened.lock().unwrap().push(url.to_string());
        true
    }

    fn open_redirect(&self) -> Option<Redirect> {
        Some(Redirect {
            address: "http://127.0.0.1:9/back".into(),
            state: STATE.into(),
        })
    }

    fn await_redirect(&self, state: &str, _: Duration) -> Option<String> {
        (state == STATE).then(|| format!("state={STATE}&code=c%2F1"))
    }

    fn cancelled(&self) -> bool {
        false
    }
}

struct AtDesk(Arc<Anna>);

impl Person for AtDesk {
    fn ui(&self) -> Arc<dyn Ui> {
        self.0.clone()
    }

    fn allows(&self, _: &Found, _: &Manifest) -> Option<bool> {
        Some(true)
    }

    fn unlock(&self, _: &Path, _: HostKind) -> Result<Unlocked, Error> {
        Err(Error::NotAllowed("no project is open".into()))
    }
}

pub struct Desk {
    home: tempfile::TempDir,
    pub anna: Arc<Anna>,
    machine: Arc<Machine>,
}

impl Desk {
    pub fn new() -> Desk {
        let home = tempfile::tempdir().unwrap();
        for name in [
            "HOME",
            "USERPROFILE",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
            "APPDATA",
        ] {
            std::env::set_var(name, home.path());
        }
        for name in ["http_proxy", "https_proxy", "all_proxy"] {
            std::env::remove_var(name);
            std::env::remove_var(name.to_uppercase());
        }
        let programs = home.path().join("programs");
        std::fs::create_dir(&programs).unwrap();
        std::env::set_var("PATH", &programs);
        let anna = Arc::new(Anna::default());
        let places = Places {
            project: None,
            person: None,
            system: Vec::new(),
        };
        let machine = Machine::new(
            Library::new(places, Vec::new()),
            Arc::new(AtDesk(anna.clone())),
            Arc::new(Network::new(Policy::default())),
        )
        .unwrap();
        Desk {
            home,
            anna,
            machine: Arc::new(machine),
        }
    }

    pub fn path(&self) -> &Path {
        self.home.path()
    }

    /// The plugin as joy asks it about remotes.
    pub fn plugin(&self, id: &str) -> Arc<dyn RemotePlugin> {
        let plugins = Remotes::new(self.machine.clone()).list(&asking());
        plugins
            .into_iter()
            .find(|plugin| plugin.id() == id)
            .unwrap_or_else(|| panic!("{id} is part of joy"))
    }

    /// Anna gives the plugin its permission.
    pub fn allow(&self, id: &str) {
        self.machine.allowed_one(id, asking().host).unwrap();
    }

    /// Runs `joy <id> <command>` and answers its output tree.
    pub fn run(&self, id: &str, command: &str, args: &[(&str, &str)]) -> Result<String, Error> {
        self.run_with(&asking(), id, command, args)
    }

    pub fn run_with(
        &self,
        asking: &Asking,
        id: &str,
        command: &str,
        args: &[(&str, &str)],
    ) -> Result<String, Error> {
        let chosen = self.machine.allowed_one(id, asking.host)?;
        let scope = self.machine.call(&chosen, asking, false)?;
        let args: Vec<(String, String)> = args
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        chosen.plugin.run(&scope, command, &args)
    }
}

pub fn asking() -> Asking {
    Asking::rootless().with_host(HostKind::Interactive)
}

/// Puts a server into the person's own settings of the plugin.
pub fn enter(id: &str, address: &str, values: &[(&str, &str)]) {
    enter_into(Layer::Person, id, address, values);
}

pub fn enter_into(layer: Layer, id: &str, address: &str, values: &[(&str, &str)]) {
    let server = Server {
        name: "Ours".into(),
        address: address.into(),
        values: values
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
    };
    PluginFiles::new(id)
        .unwrap()
        .change_server(layer, &server)
        .unwrap();
}
