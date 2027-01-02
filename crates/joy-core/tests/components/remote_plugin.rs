// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A plugin that handles every remote and is signed in as one account, or as
//! nobody.
#![cfg(unix)]

use std::sync::Arc;

use joy_core::plugins::remote::{
    self, Access, Account, Asking, Credential, MailAddress, Refusal, Release, RemotePlugin,
    RemotePlugins, Repositories, Server,
};
use joy_core::plugins::Error;

#[derive(Clone, Default)]
struct Plugin {
    account: Option<Account>,
    /// An address it knows as made up, and whose it is.
    alias: Option<(String, String)>,
}

/// Registers the plugin; `addresses` are the verified ones of `login`.
pub fn signed_in(login: &str, addresses: &[&str]) {
    let account = Account {
        id: "1".into(),
        login: login.into(),
        name: None,
        addresses: addresses
            .iter()
            .map(|address| MailAddress {
                address: address.to_string(),
                primary: false,
                verified: true,
            })
            .collect(),
        held_by: None,
    };
    register(Plugin {
        account: Some(account),
        ..Plugin::default()
    });
}

pub fn signed_out() {
    register(Plugin::default());
}

/// Nobody is signed in, and `address` hides the one of `login`.
pub fn knows_alias(address: &str, login: &str) {
    register(Plugin {
        alias: Some((address.into(), login.into())),
        ..Plugin::default()
    });
}

fn register(plugin: Plugin) {
    remote::register(Arc::new(plugin));
}

impl RemotePlugins for Plugin {
    fn list(&self, _: &Asking) -> Vec<Arc<dyn RemotePlugin>> {
        vec![Arc::new(self.clone())]
    }
}

impl RemotePlugin for Plugin {
    fn id(&self) -> &str {
        "github"
    }
    fn display(&self) -> &str {
        "GitHub"
    }
    fn handles(&self, _: &str, _: &Asking) -> bool {
        true
    }
    fn servers(&self, _: &Asking) -> Vec<Server> {
        Vec::new()
    }
    fn accounts(&self, _: &str, _: &Asking) -> Result<Vec<Account>, Error> {
        Ok(self.account.iter().cloned().collect())
    }
    fn credential(&self, _: &str, _: Access, _: bool, _: &Asking) -> Result<Credential, Refusal> {
        Err(Refusal {
            reason: "no-sign-in".into(),
            message: "not signed in".into(),
            next_step: None,
            ttl_s: 0,
        })
    }
    fn web_url(&self, _: &str, _: &Asking) -> Option<String> {
        None
    }
    fn account(&self, _: &str, _: &Asking) -> Result<Account, Error> {
        self.account
            .clone()
            .ok_or_else(|| Error::NeedsSignIn("not signed in".into()))
    }
    fn own_keys(&self, _: &str, _: &[String], _: &Asking) -> Vec<String> {
        Vec::new()
    }
    fn recognise_address(&self, address: &str, _: &Asking) -> Option<String> {
        let (alias, login) = self.alias.as_ref()?;
        (alias == address).then(|| login.clone())
    }
    fn publish_release(&self, _: &str, _: &Release, _: &Asking) -> Result<Option<String>, Error> {
        Ok(None)
    }
    fn repositories(&self) -> Option<&dyn Repositories> {
        None
    }
}
