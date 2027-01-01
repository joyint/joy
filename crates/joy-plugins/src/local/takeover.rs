// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Brings the sign-ins an older joy made into the plugins of this machine.

use std::time::Duration;

use joy_core::host::{process_host, HostKind};
use joy_core::keychain;
use joy_core::migrations::m_2027_01_forge_accounts::{self, Secrets};
use joy_core::plugins::Error;

use super::secrets::{in_store_within, Holder, Keychain};
use crate::services::{SecretScope, Secrets as _};
use crate::signature::JOYINT;

/// On macOS the system asks the person whether joy may read what `joy-forge`
/// wrote.
const ANSWERS_WITHIN: Duration =
    Duration::from_secs(if cfg!(target_os = "macos") { 60 } else { 5 });

/// Called by the CLI and the desktop app when they start, before a plugin is
/// asked anything. Somebody who acts for the person leaves their sign-ins
/// alone.
pub fn take_over() {
    if process_host() != HostKind::Delegated {
        m_2027_01_forge_accounts::take_over(&OfThisMachine);
    }
}

struct OfThisMachine;

fn of_joyint(plugin: &str) -> Result<Keychain, Error> {
    Keychain::new(plugin, &Holder::Maker(JOYINT.to_string()), None)
}

fn old<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, keychain::Error> + Send + 'static,
) -> Result<Option<T>, Error> {
    match in_store_within(ANSWERS_WITHIN, call) {
        Some(Ok(answer)) => Ok(Some(answer)),
        Some(Err(keychain::Error::NoEntry)) => Ok(None),
        Some(Err(error)) => Err(Error::Unavailable(error.to_string())),
        None => Err(Error::Unavailable("the keychain does not answer".into())),
    }
}

impl Secrets for OfThisMachine {
    fn get(&self, plugin: &str, address: &str, key: &str) -> Result<Option<String>, Error> {
        of_joyint(plugin)?.get(SecretScope::User, address, key)
    }

    fn set(&self, plugin: &str, address: &str, key: &str, value: &str) -> Result<(), Error> {
        of_joyint(plugin)?.set(SecretScope::User, address, key, Some(value))
    }

    fn old(&self, service: &str, user: &str) -> Result<Option<String>, Error> {
        let (service, user) = (service.to_string(), user.to_string());
        old(move || keychain::get(&service, &user))
    }

    fn remove_old(&self, service: &str, user: &str) -> Result<(), Error> {
        let (service, user) = (service.to_string(), user.to_string());
        old(move || keychain::delete(&service, &user)).map(|_| ())
    }
}
