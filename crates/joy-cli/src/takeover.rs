// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Brings the sign-ins an older joy made into the plugins of this machine.

use joy_core::host::{process_host, HostKind};
use joy_core::migrations::m_2027_01_forge_accounts::{self, Secrets};
use joy_core::plugins::Error;
use joy_plugins::local::{Holder, Keychain};
use joy_plugins::services::{SecretScope, Secrets as _};
use joy_plugins::signature::JOYINT;

/// Somebody who acts for the person leaves their sign-ins alone.
pub fn run() {
    if process_host() != HostKind::Delegated {
        m_2027_01_forge_accounts::take_over(&OfThisMachine);
    }
}

struct OfThisMachine;

fn keychain(plugin: &str) -> Result<Keychain, Error> {
    Keychain::new(plugin, &Holder::Maker(JOYINT.to_string()), None)
}

impl Secrets for OfThisMachine {
    fn get(&self, plugin: &str, address: &str, key: &str) -> Result<Option<String>, Error> {
        keychain(plugin)?.get(SecretScope::User, address, key)
    }

    fn set(&self, plugin: &str, address: &str, key: &str, value: &str) -> Result<(), Error> {
        keychain(plugin)?.set(SecretScope::User, address, key, Some(value))
    }
}
