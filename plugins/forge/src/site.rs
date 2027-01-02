// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! One server: where it is, how it is asked, and which app registration signs
//! a person in.

use joy_plugin_sdk::config::{self, Server};

use crate::address::{server_address, Place};
use crate::api::Api;
use crate::refused::{Answer, Refused, Why};
use crate::Forge;

pub const CLIENT_ID: &str = "client-id";
pub const CLIENT_SECRET: &str = "client-secret";
pub const SCOPES: &str = "scopes";
pub const API: &str = "api-address";
pub const AUTHORIZE: &str = "authorize-address";
pub const TOKEN: &str = "token-address";
pub const DEVICE: &str = "device-address";

/// A server the plugin recognises without asking.
pub struct Known {
    pub address: &'static str,
    /// Other names of the same server.
    pub also: &'static [&'static str],
}

/// Where a server answers, below its address.
pub struct Paths {
    pub authorize: &'static str,
    pub token: &'static str,
    /// `None` where no sign-in with a code to type exists.
    pub device: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    /// What credentials are kept under.
    pub address: String,
    /// The same as a person writes it.
    pub name: String,
    pub api: String,
    pub authorize: String,
    pub token: String,
    pub device: Option<String>,
    pub client_id: Option<String>,
    /// What a sign-in asks for, where the settings say so.
    pub scopes: Option<String>,
    /// The plugin knows it, or it is in the settings.
    pub listed: bool,
    /// The plugin knows it, or the machine's settings list it.
    pub own: bool,
}

/// A server and the repository asked about, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub site: Site,
    pub path: Option<String>,
}

impl Target {
    pub fn of<F: Forge>(url: &str) -> Answer<Target> {
        target::<F>(url, &config::servers())
            .ok_or_else(|| Refused::new(Why::Invalid, format!("{url:?} names no server")))
    }

    /// The server alone.
    pub fn server(&self) -> Target {
        Target {
            site: self.site.clone(),
            path: None,
        }
    }

    pub fn repository(&self) -> Answer<&str> {
        self.path.as_deref().ok_or_else(|| {
            Refused::new(
                Why::Invalid,
                format!("the address names no repository on {}", self.site.name),
            )
        })
    }
}

pub(crate) fn target<F: Forge>(url: &str, servers: &[Server]) -> Option<Target> {
    let mut place = Place::parse(url)?;
    for known in F::KNOWN {
        if known.also.contains(&place.host.as_str()) {
            place.host = Place::parse(known.address)?.host;
            place.port = None;
        }
    }
    let mut own: Vec<(Place, &Server)> = servers
        .iter()
        .filter_map(|server| Some((Place::parse(&server_address(&server.address)?)?, server)))
        .filter(|(base, _)| place.below(base).is_some())
        .collect();
    own.sort_by_key(|(base, _)| std::cmp::Reverse(base.path.len()));
    let (site, path) = match own.first() {
        Some((base, server)) => (
            Site::listed::<F>(server)?,
            place.below(base).unwrap_or_default(),
        ),
        None => (Site::at::<F>(&place.server()), place.path.as_str()),
    };
    Some(Target {
        path: (!path.is_empty()).then(|| path.to_string()),
        site,
    })
}

impl Site {
    fn at<F: Forge>(address: &str) -> Site {
        let known = F::KNOWN.iter().find(|known| known.address == address);
        let paths = F::PATHS;
        Site {
            address: address.to_string(),
            name: address
                .split_once("://")
                .map_or(address, |(_, name)| name)
                .to_string(),
            api: F::api(address),
            authorize: format!("{address}{}", paths.authorize),
            token: format!("{address}{}", paths.token),
            device: paths.device.map(|path| format!("{address}{path}")),
            client_id: None,
            scopes: None,
            listed: known.is_some(),
            own: known.is_some(),
        }
    }

    /// A server from the settings. What is set there beats what the plugin
    /// knows.
    fn listed<F: Forge>(server: &Server) -> Option<Site> {
        let mut site = Site::at::<F>(&server_address(&server.address)?);
        site.listed = true;
        site.own = true;
        for (key, value) in &server.values {
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            match key.as_str() {
                CLIENT_ID => site.client_id = Some(value.to_string()),
                SCOPES => site.scopes = Some(value.to_string()),
                API => site.api = value.trim_end_matches('/').to_string(),
                AUTHORIZE => site.authorize = value.to_string(),
                TOKEN => site.token = value.to_string(),
                DEVICE if site.device.is_some() => site.device = Some(value.to_string()),
                _ => {}
            }
        }
        Some(site)
    }

    /// Asks this server's API, as the holder of `token` or as nobody.
    pub fn api<F: Forge>(&self, token: Option<&str>) -> Api<'_> {
        Api::new::<F>(self, token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Sample;

    fn server(address: &str, values: &[(&str, &str)]) -> Server {
        Server {
            name: "Ours".into(),
            address: address.into(),
            values: values
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        }
    }

    #[test]
    fn a_known_server_is_recognised_and_its_registration_comes_from_the_settings() {
        for url in [
            "https://forge.example.com/acme/api.git",
            "git@forge.example.com:acme/api.git",
            "ssh://git@ssh.forge.example.com:443/acme/api.git",
        ] {
            let target = target::<Sample>(url, &[]).unwrap();
            assert_eq!(target.site.address, "https://forge.example.com", "{url}");
            assert_eq!(target.site.client_id, None, "{url}");
            assert_eq!(target.path.as_deref(), Some("acme/api"), "{url}");
            assert!(target.site.listed);
        }
    }

    #[test]
    fn an_unknown_server_has_no_registration() {
        let target = target::<Sample>("git@git.example.org:acme/api.git", &[]).unwrap();
        assert_eq!(target.site.address, "https://git.example.org");
        assert_eq!(target.site.client_id, None);
        assert!(!target.site.listed);
    }

    #[test]
    fn the_settings_say_how_a_server_is_asked() {
        let servers = [
            server("git.example.org", &[]),
            server(
                "https://git.example.org/code/",
                &[
                    (CLIENT_ID, "ours"),
                    (API, "https://git.example.org/code/rest/"),
                    (SCOPES, ""),
                ],
            ),
        ];
        let url = "https://git.example.org/code/acme/api.git";
        let target = target::<Sample>(url, &servers).unwrap();
        assert_eq!(target.site.address, "https://git.example.org/code");
        assert_eq!(target.site.name, "git.example.org/code");
        assert_eq!(target.site.api, "https://git.example.org/code/rest");
        assert_eq!(target.site.client_id.as_deref(), Some("ours"));
        assert_eq!(target.site.scopes, None);
        assert_eq!(target.path.as_deref(), Some("acme/api"));
    }

    #[test]
    fn the_settings_beat_what_the_plugin_knows() {
        let servers = [server("https://forge.example.com", &[(CLIENT_ID, "ours")])];
        let target = target::<Sample>("https://forge.example.com", &servers).unwrap();
        assert_eq!(target.site.client_id.as_deref(), Some("ours"));
        assert_eq!(target.path, None);
    }

    #[test]
    fn a_known_server_has_the_registration_the_host_gives_and_nothing_else() {
        let url = "https://forge.example.com/acme/api.git";
        let given = [server("https://forge.example.com", &[(CLIENT_ID, "joy")])];
        let found = target::<Sample>(url, &given).unwrap();
        assert_eq!(found.site.client_id.as_deref(), Some("joy"));
        let found = target::<Sample>(url, &[]).unwrap();
        assert_eq!(found.site.client_id, None);
        let empty = [server("https://forge.example.com", &[(CLIENT_ID, "")])];
        let found = target::<Sample>(url, &empty).unwrap();
        assert_eq!(found.site.client_id, None);
    }
}
