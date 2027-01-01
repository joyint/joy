// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A plugin that handles every remote and is signed in as one account, or as
//! nobody.

use std::sync::Arc;

use joy_core::plugins::remote::{
    self, Access, Account, Asking, Credential, MailAddress, Refusal, Release, RemotePlugin,
    RemotePlugins, Repositories, Server,
};
use joy_core::plugins::Error;

#[derive(Clone)]
struct SignedIn(Option<Account>);

/// Registers the plugin; `addresses` are the verified ones of `login`.
pub fn signed_in(login: &str, addresses: &[&str]) {
    register(Some(Account {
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
    }));
}

pub fn signed_out() {
    register(None);
}

fn register(account: Option<Account>) {
    remote::register(Arc::new(SignedIn(account)));
}

impl RemotePlugins for SignedIn {
    fn list(&self) -> Vec<Arc<dyn RemotePlugin>> {
        vec![Arc::new(self.clone())]
    }
}

impl RemotePlugin for SignedIn {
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
        Ok(self.0.iter().cloned().collect())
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
        self.0
            .clone()
            .ok_or_else(|| Error::NeedsSignIn("not signed in".into()))
    }
    fn own_keys(&self, _: &str, _: &[String], _: &Asking) -> Vec<String> {
        Vec::new()
    }
    fn recognise_address(&self, _: &str, _: &Asking) -> Option<String> {
        None
    }
    fn publish_release(&self, _: &str, _: &Release, _: &Asking) -> Result<Option<String>, Error> {
        Ok(None)
    }
    fn repositories(&self) -> Option<&dyn Repositories> {
        None
    }
}
