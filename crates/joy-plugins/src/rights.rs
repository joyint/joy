// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a plugin may reach.

use std::collections::BTreeMap;

use joy_core::plugins::Error;
use joy_core::vcs::remote_url::{RemoteUrl, Transport};
use serde::{Deserialize, Serialize};

pub use crate::bindings::plugin::{Host, ItemRights, Rights};

/// Whether `asked` needs nothing beyond `allowed`.
pub fn within(asked: &Rights, allowed: &Rights) -> bool {
    asked.hosts.iter().all(|host| covers_host(allowed, host))
        && allowed.items.contains(asked.items)
        && asked.commands.iter().all(|c| allowed.commands.contains(c))
        && asked.env.iter().all(|name| allowed.env.contains(name))
        && (allowed.vouches_identity || !asked.vouches_identity)
}

fn covers_host(allowed: &Rights, asked: &Host) -> bool {
    allowed.hosts.iter().any(|host| match (host, asked) {
        (Host::Name(pattern), Host::Name(name)) => {
            pattern.eq_ignore_ascii_case(name)
                || (!name.starts_with("*.") && name_matches(pattern, name))
        }
        (Host::Remotes, Host::Remotes) => true,
        (Host::Setting(one), Host::Setting(other)) => one == other,
        _ => false,
    })
}

/// No rights at all.
pub fn none() -> Rights {
    Rights {
        hosts: Vec::new(),
        items: ItemRights::empty(),
        commands: Vec::new(),
        env: Vec::new(),
        vouches_identity: false,
    }
}

/// A server as [`Listed`] names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ListedHost {
    Server(String),
    /// The project's remotes the plugin handles.
    Remotes,
    /// What a person enters in this setting.
    Setting(String),
}

/// Rights as they are kept and shown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub network: Vec<ListedHost>,
    /// `read`, `create` and `change`.
    pub items: Vec<String>,
    pub commands: Vec<String>,
    pub environment: Vec<String>,
    pub vouches_identity: bool,
}

const ITEM_RIGHTS: [(&str, ItemRights); 3] = [
    ("read", ItemRights::READ),
    ("create", ItemRights::CREATE),
    ("change", ItemRights::CHANGE),
];

impl From<&Rights> for Listed {
    fn from(rights: &Rights) -> Listed {
        let network = rights.hosts.iter().map(|host| match host {
            Host::Name(name) => ListedHost::Server(name.clone()),
            Host::Remotes => ListedHost::Remotes,
            Host::Setting(key) => ListedHost::Setting(key.clone()),
        });
        let items = ITEM_RIGHTS
            .iter()
            .filter(|(_, right)| rights.items.contains(*right))
            .map(|(word, _)| word.to_string());
        Listed {
            network: network.collect(),
            items: items.collect(),
            commands: rights.commands.clone(),
            environment: rights.env.clone(),
            vouches_identity: rights.vouches_identity,
        }
    }
}

impl From<&Listed> for Rights {
    fn from(listed: &Listed) -> Rights {
        let hosts = listed.network.iter().map(|host| match host {
            ListedHost::Server(name) => Host::Name(name.clone()),
            ListedHost::Remotes => Host::Remotes,
            ListedHost::Setting(key) => Host::Setting(key.clone()),
        });
        let items = ITEM_RIGHTS
            .iter()
            .filter(|(word, _)| listed.items.iter().any(|item| item == word))
            .fold(ItemRights::empty(), |all, (_, right)| all | *right);
        Rights {
            hosts: hosts.collect(),
            items,
            commands: listed.commands.clone(),
            env: listed.environment.clone(),
            vouches_identity: listed.vouches_identity,
        }
    }
}

/// Whether the plugin creates or changes items, which makes it a member of the
/// project.
pub fn writes_items(rights: &Rights) -> bool {
    rights.items.contains(ItemRights::CREATE) || rights.items.contains(ItemRights::CHANGE)
}

/// `*.example.com` stands for every server below `example.com`, not for
/// `example.com` itself.
pub(crate) fn name_matches(pattern: &str, host: &str) -> bool {
    let (pattern, host) = (pattern.to_ascii_lowercase(), host.to_ascii_lowercase());
    match pattern.strip_prefix("*.") {
        Some(domain) => host
            .strip_suffix(domain)
            .and_then(|below| below.strip_suffix('.'))
            .is_some_and(|below| !below.is_empty()),
        None => pattern == host,
    }
}

/// One server as it was written down: in a remote, a setting or a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Address {
    pub host: String,
    /// The port and the scheme, where the address says how HTTP reaches it.
    http: Option<(bool, u16)>,
}

impl Address {
    /// A bare `host` or `host:port` means https.
    pub fn parse(text: &str) -> Option<Address> {
        let text = text.trim();
        let bare = !text.contains("://") && !text.contains('@') && !text.contains('/');
        let url = match bare {
            true => RemoteUrl::parse(&format!("https://{text}"))?,
            false => RemoteUrl::parse(text)?,
        };
        if url.host.is_empty() {
            return None;
        }
        let http = match url.transport {
            Transport::Https => Some((true, url.port.unwrap_or(443))),
            Transport::Http => Some((false, url.port.unwrap_or(80))),
            _ => None,
        };
        Some(Address {
            host: url.host,
            http,
        })
    }

    /// Whether both name the same server. An SSH address says nothing about the
    /// web's port.
    pub fn is(&self, other: &Address) -> bool {
        self.host.eq_ignore_ascii_case(&other.host)
            && match (self.http, other.http) {
                (Some(one), Some(other)) => one == other,
                _ => true,
            }
    }

    /// Whether a request reaches this server the way it was written down.
    /// Encrypted is never less than plain.
    fn takes(&self, secure: bool, host: &str, port: u16) -> bool {
        if !self.host.eq_ignore_ascii_case(host) {
            return false;
        }
        match self.http {
            Some((true, own)) => secure && (port == own || port == 443),
            Some((false, own)) => port == own || (secure && port == 443),
            None => secure && port == 443,
        }
    }
}

/// The servers one call may reach.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Reach {
    names: Vec<String>,
    addresses: Vec<Address>,
}

impl Reach {
    pub fn names(rights: &Rights) -> Reach {
        let names = rights.hosts.iter().filter_map(|host| match host {
            Host::Name(name) => Some(name.clone()),
            _ => None,
        });
        Reach {
            names: names.collect(),
            addresses: Vec::new(),
        }
    }

    pub fn open(&mut self, address: &str) {
        self.addresses.extend(Address::parse(address));
    }

    pub fn allows(&self, secure: bool, host: &str, port: u16) -> bool {
        let named = secure && port == 443 && self.names.iter().any(|n| name_matches(n, host));
        named || self.addresses.iter().any(|a| a.takes(secure, host, port))
    }
}

/// Fills a command the plugin names with its values, one argument per word.
/// The command has to be written exactly as it was allowed.
pub(crate) fn fill_command(
    allowed: &[String],
    command: &str,
    values: &[(String, String)],
) -> Result<Vec<String>, Error> {
    if !allowed.iter().any(|known| known == command) {
        return Err(Error::Denied(format!("the plugin may not run `{command}`")));
    }
    let values: BTreeMap<&str, &str> = values
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let words = command.split_whitespace().map(|word| {
        let Some(name) = word.strip_prefix('<').and_then(|w| w.strip_suffix('>')) else {
            return Ok(word.to_string());
        };
        let value = values
            .get(name)
            .ok_or_else(|| Error::Invalid(format!("`{command}` needs a value for <{name}>")))?;
        if value.is_empty() || value.starts_with('-') || value.chars().any(char::is_control) {
            return Err(Error::Invalid(format!(
                "{value:?} cannot stand for <{name}> in `{command}`"
            )));
        }
        Ok(value.to_string())
    });
    let filled = words.collect::<Result<Vec<String>, Error>>()?;
    match command.split_whitespace().next() {
        Some(program) if !program.contains(['<', '/', '\\']) => Ok(filled),
        _ => Err(Error::Denied(format!(
            "`{command}` does not begin with a program's name"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reach(names: &[&str], addresses: &[&str]) -> Reach {
        let mut rights = none();
        rights.hosts = names.iter().map(|n| Host::Name(n.to_string())).collect();
        let mut reach = Reach::names(&rights);
        addresses.iter().for_each(|a| reach.open(a));
        reach
    }

    #[test]
    fn a_name_opens_that_server_and_a_wildcard_those_below() {
        let reach = reach(&["api.example.com", "*.example.org"], &[]);
        for host in ["api.example.com", "API.example.com", "a.b.example.org"] {
            assert!(reach.allows(true, host, 443), "{host}");
        }
        for host in [
            "example.com",
            "example.org",
            "badexample.org",
            "api.example.com.evil.test",
        ] {
            assert!(!reach.allows(true, host, 443), "{host}");
        }
    }

    #[test]
    fn a_name_is_never_reached_unencrypted_or_on_another_port() {
        let reach = reach(&["api.example.com"], &[]);
        assert!(!reach.allows(false, "api.example.com", 80));
        assert!(!reach.allows(true, "api.example.com", 8443));
    }

    #[test]
    fn an_address_opens_its_own_port_and_scheme() {
        let reach = reach(
            &[],
            &[
                "http://git.example.com:3000/acme/api.git",
                "git@ssh.example.com:acme/api.git",
                "forge.example.com:8443",
            ],
        );
        assert!(reach.allows(false, "git.example.com", 3000));
        assert!(!reach.allows(false, "git.example.com", 80));
        assert!(reach.allows(true, "ssh.example.com", 443));
        assert!(!reach.allows(false, "ssh.example.com", 80));
        assert!(reach.allows(true, "forge.example.com", 8443));
        assert!(!reach.allows(false, "forge.example.com", 8443));
    }

    #[test]
    fn a_local_path_opens_nothing() {
        assert_eq!(
            reach(&[], &["/srv/git/api.git", "", "file:///srv/x"]),
            reach(&[], &[])
        );
    }

    #[test]
    fn a_command_is_filled_word_by_word() {
        let allowed = ["tool token --host <server> --user <name>".to_string()];
        let values = [
            ("server".to_string(), "git.example.com".to_string()),
            ("name".to_string(), "anna; rm -rf x".to_string()),
        ];
        assert_eq!(
            fill_command(&allowed, &allowed[0], &values).unwrap(),
            [
                "tool",
                "token",
                "--host",
                "git.example.com",
                "--user",
                "anna; rm -rf x"
            ]
        );
    }

    #[test]
    fn only_a_named_command_with_plain_values_runs() {
        let allowed = ["tool token --host <server>".to_string()];
        let value = |v: &str| vec![("server".to_string(), v.to_string())];
        assert!(matches!(
            fill_command(&allowed, "tool logout", &[]),
            Err(Error::Denied(_))
        ));
        for bad in ["", "--all", "a\nb"] {
            assert!(
                matches!(
                    fill_command(&allowed, &allowed[0], &value(bad)),
                    Err(Error::Invalid(_))
                ),
                "{bad:?}"
            );
        }
        assert!(fill_command(&allowed, &allowed[0], &[]).is_err());
        let by_path = ["/tmp/tool run".to_string()];
        assert!(fill_command(&by_path, &by_path[0], &[]).is_err());
    }

    #[test]
    fn listed_rights_are_the_same_rights() {
        let rights = Rights {
            hosts: vec![
                Host::Name("api.example.com".into()),
                Host::Remotes,
                Host::Setting("server".into()),
            ],
            items: ItemRights::READ | ItemRights::CHANGE,
            commands: vec!["tool token".into()],
            env: vec!["TOOL_TOKEN".into()],
            vouches_identity: true,
        };
        let listed = Listed::from(&rights);
        assert_eq!(listed.items, ["read", "change"]);
        let again = Rights::from(&listed);
        assert!(within(&rights, &again) && within(&again, &rights));
    }

    #[test]
    fn a_plugin_that_wants_more_is_not_within_what_was_allowed() {
        let mut allowed = none();
        allowed.hosts = vec![Host::Name("*.example.com".into()), Host::Remotes];
        allowed.items = ItemRights::READ;
        let mut asked = none();
        asked.hosts = vec![Host::Name("api.example.com".into())];
        assert!(within(&asked, &allowed));
        asked.items = ItemRights::READ | ItemRights::CHANGE;
        assert!(!within(&asked, &allowed));
        asked.items = ItemRights::empty();
        asked.hosts = vec![Host::Setting("server".into())];
        assert!(!within(&asked, &allowed));
    }
}
