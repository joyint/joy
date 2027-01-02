// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a plugin for a forge says about itself, and its settings: a list of
//! servers, each with its app registration.

use joy_plugin_sdk::plugin::{global, Field, Host, ItemRights, Manifest, Rights};
use joy_plugin_sdk::settings;
use joy_plugin_sdk::Error;

use crate::address::server_address;
use crate::site::{API, AUTHORIZE, CLIENT_ID, CLIENT_SECRET, DEVICE, SCOPES, TOKEN};
use crate::Forge;

/// The argument that names a server.
pub const SERVER: &str = "server";

pub fn describe<F: Forge>(version: &str) -> Manifest {
    let named = F::HOSTS.iter().map(|host| Host::Name(host.to_string()));
    let own = [Host::Remotes, Host::Setting(SERVER.to_string())];
    Manifest {
        id: F::ID.to_string(),
        display: F::DISPLAY.to_string(),
        version: version.to_string(),
        summary: F::texts().summary(),
        rights: Rights {
            hosts: named.chain(own).collect(),
            items: ItemRights::empty(),
            commands: F::COMMANDS.iter().map(ToString::to_string).collect(),
            env: F::ENV.iter().map(ToString::to_string).collect(),
            vouches_identity: true,
        },
    }
}

pub fn settings<F: Forge>() -> Vec<Field> {
    let client_id = F::CLIENT_IDS
        .iter()
        .fold(global(CLIENT_ID).per_server(), |setting, (address, id)| {
            setting.built_in_for(address, id)
        });
    let mut fields = settings![F::texts();
        client_id,
        global(CLIENT_SECRET).per_server().secret(),
        global(SCOPES).per_server(),
        global(API).per_server().address(),
        global(AUTHORIZE).per_server().address(),
        global(TOKEN).per_server().address(),
    ];
    if F::PATHS.device.is_some() {
        fields.extend(settings![F::texts(); global(DEVICE).per_server().address()]);
    }
    fields
}

pub fn check<F: Forge>(key: &str, value: &str) -> Result<(), Error> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(());
    }
    let wrong = |text: String| Err(Error::Invalid(text));
    match key {
        SERVER | API | AUTHORIZE | TOKEN | DEVICE if server_address(value).is_none() => {
            wrong(format!("{value:?} is no web address"))
        }
        CLIENT_ID if value.contains(char::is_whitespace) => {
            wrong("a client ID has no blanks".to_string())
        }
        SCOPES => F::check_scopes(value).map_err(Error::Invalid),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Sample;

    #[test]
    fn a_servers_settings_are_all_optional_and_only_one_is_secret() {
        let fields = settings::<Sample>();
        assert!(fields.iter().all(|field| !field.required));
        let secret: Vec<&str> = fields
            .iter()
            .filter(|field| field.secret)
            .map(|field| field.key.as_str())
            .collect();
        assert_eq!(secret, [CLIENT_SECRET]);
    }

    #[test]
    fn an_address_that_is_none_is_refused() {
        assert!(check::<Sample>(API, "https://git.example.com/api").is_ok());
        assert!(check::<Sample>(API, "").is_ok());
        assert!(check::<Sample>(TOKEN, "git@git.example.com:acme").is_err());
        assert!(check::<Sample>(CLIENT_ID, "a b").is_err());
    }
}
