// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a plugin for a forge says about itself, and its settings: a list of
//! servers, each with its app registration.

use joy_plugin_sdk::plugin::{Field, FieldScope, Host, ItemRights, Manifest, Rights};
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
        summary: F::SUMMARY.to_string(),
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
    let mut fields = vec![
        field(CLIENT_ID, "Client ID", "text"),
        field(CLIENT_SECRET, "Client secret", "text"),
        field(SCOPES, "Scopes", "text"),
        field(API, "API address", "server"),
        field(AUTHORIZE, "Authorize address", "server"),
        field(TOKEN, "Token address", "server"),
    ];
    fields[1].secret = true;
    fields[2].default_value = Some(F::SCOPES.to_string());
    if F::PATHS.device.is_some() {
        fields.push(field(DEVICE, "Device address", "server"));
    }
    fields
}

fn field(key: &str, label: &str, kind: &str) -> Field {
    Field {
        key: key.to_string(),
        label: label.to_string(),
        kind: kind.to_string(),
        scope: FieldScope::Server,
        personal: false,
        required: false,
        secret: false,
        default_value: None,
    }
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
