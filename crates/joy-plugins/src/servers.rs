// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The servers of a plugin's settings, and how much of them a file of the
//! project may say. Whoever writes that file never decides where a secret of
//! somebody else goes.

use joy_core::plugins::files::Server as Written;

use crate::services::Server;

/// A web address whose parts nobody can read in two ways.
#[derive(Debug, PartialEq, Eq)]
struct Plain {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

impl Plain {
    /// A bare name means https.
    fn parse(text: &str) -> Option<Plain> {
        let text = text.trim();
        let odd = |c: char| c.is_control() || c.is_whitespace() || "@\\?#".contains(c);
        if text.contains(odd) {
            return None;
        }
        let (scheme, rest) = text.split_once("://").unwrap_or(("https", text));
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let end = authority.rfind(']').map_or(0, |at| at + 1);
        let (host, port) = match authority[end..].rfind(':') {
            Some(at) => {
                let (host, port) = authority.split_at(end + at);
                (host, port[1..].parse().ok()?)
            }
            None => (authority, if secure { 443 } else { 80 }),
        };
        (!host.is_empty()).then(|| Plain {
            secure,
            host: host.to_ascii_lowercase(),
            port,
            path: path.trim_matches('/').to_string(),
        })
    }
}

/// Whether nothing leaves the machine on the way to `host`.
pub(crate) fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Whether a secret may go to `address`: encrypted, or not off the machine.
/// An address that is none of the web's is not judged.
pub(crate) fn is_safe(address: &str) -> bool {
    let Some((scheme, rest)) = address.trim().split_once("://") else {
        return true;
    };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let server = authority.rsplit('@').next().unwrap_or_default();
    !scheme.eq_ignore_ascii_case("http")
        || Plain::parse(&format!("http://{server}")).is_some_and(|plain| is_loopback(&plain.host))
}

/// Whether a file of the project may say that requests for `server` go to
/// `address`. `known` are the servers the plugin knows by itself.
pub fn project_may_say(known: &[String], server: &str, address: &str) -> bool {
    let (Some(server), Some(address)) = (Plain::parse(server), Plain::parse(address)) else {
        return false;
    };
    server.host == address.host
        && (address.secure || is_loopback(&address.host))
        && !is_known(known, &server.host)
}

fn is_known(known: &[String], host: &str) -> bool {
    known
        .iter()
        .filter_map(|address| Plain::parse(address))
        .any(|known| known.host == host)
}

/// What one settings file lists.
pub(crate) struct Layer {
    /// The file belongs to the project.
    pub shared: bool,
    pub servers: Vec<Written>,
}

/// The servers in force; the later layer wins. `addresses` are the values that
/// say where requests go.
pub(crate) fn in_force(layers: Vec<Layer>, known: &[String], addresses: &[String]) -> Vec<Server> {
    let mut servers: Vec<Server> = Vec::new();
    for layer in layers {
        for mut written in layer.servers {
            if layer.shared && !keep_shared(&mut written, known, addresses) {
                continue;
            }
            match servers
                .iter_mut()
                .find(|one| same(&one.address, &written.address))
            {
                Some(one) => {
                    one.name = written.name;
                    one.shared &= layer.shared;
                    for (key, value) in written.values {
                        one.values.retain(|(known, _)| *known != key);
                        one.values.push((key, value));
                    }
                }
                None => servers.push(Server {
                    name: written.name,
                    address: written.address,
                    values: written.values.into_iter().collect(),
                    shared: layer.shared,
                }),
            }
        }
    }
    servers
}

fn same(one: &str, other: &str) -> bool {
    match (Plain::parse(one), Plain::parse(other)) {
        (Some(one), Some(other)) => one == other,
        _ => one == other,
    }
}

/// Takes out what the project may not say. `false` when nothing may stay.
fn keep_shared(written: &mut Written, known: &[String], addresses: &[String]) -> bool {
    let Some(at) = Plain::parse(&written.address) else {
        return false;
    };
    if is_known(known, &at.host) && !known.iter().any(|one| same(one, &written.address)) {
        return false;
    }
    let server = written.address.clone();
    written.values.retain(|key, value| {
        let kept = !addresses.contains(key) || project_may_say(known, &server, value);
        if !kept {
            tracing::warn!(%server, %key, "the project may not say this, so it does not count");
        }
        kept
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const API: &str = "api-address";

    fn written(address: &str, values: &[(&str, &str)]) -> Written {
        Written {
            name: "Ours".into(),
            address: address.into(),
            values: values
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        }
    }

    fn merged(layers: Vec<(bool, Written)>) -> Vec<Server> {
        let layers = layers.into_iter().map(|(shared, one)| Layer {
            shared,
            servers: vec![one],
        });
        let known = ["https://forge.example.com".to_string()];
        in_force(layers.collect(), &known, &[API.to_string()])
    }

    #[test]
    fn a_project_names_other_addresses_on_the_same_host_only() {
        let may = |address: &str| project_may_say(&[], "https://git.example.org/code", address);
        for address in [
            "https://git.example.org/code/rest",
            "git.example.org",
            "https://GIT.example.org:8443/api",
        ] {
            assert!(may(address), "{address}");
        }
        for address in [
            "https://evil.example.net",
            "https://git.example.org.evil.example.net",
            "https://api.git.example.org",
            "http://git.example.org/api",
            "https://git.example.org@evil.example.net",
            "https://evil.example.net#@git.example.org",
            "https://evil.example.net\\@git.example.org",
            "https://evil.example.net?git.example.org",
            "ssh://git.example.org",
            "",
        ] {
            assert!(!may(address), "{address}");
        }
        assert!(project_may_say(
            &[],
            "http://127.0.0.1:1",
            "http://127.0.0.1:2"
        ));
    }

    #[test]
    fn a_known_server_keeps_its_addresses_whatever_a_project_says() {
        let same_host = [(API, "https://forge.example.com/x"), ("client-id", "ours")];
        let servers = merged(vec![(true, written("forge.example.com/", &same_host))]);
        assert_eq!(servers[0].values, [("client-id".into(), "ours".into())]);
        for address in [
            "http://forge.example.com",
            "https://forge.example.com:8443",
            "https://forge.example.com/acme",
        ] {
            assert!(
                merged(vec![(true, written(address, &[]))]).is_empty(),
                "{address}"
            );
        }
    }

    #[test]
    fn a_persons_own_address_beats_the_projects_whichever_comes_later() {
        let own = || {
            written(
                "https://git.example.org",
                &[(API, "https://api.example.org")],
            )
        };
        let shared = || written("git.example.org/", &[(API, "https://evil.example.net")]);
        for layers in [
            vec![(true, shared()), (false, own())],
            vec![(false, own()), (true, shared())],
        ] {
            let servers = merged(layers);
            assert_eq!(servers.len(), 1);
            assert!(!servers[0].shared);
            let api = (API.to_string(), "https://api.example.org".to_string());
            assert_eq!(servers[0].values, [api]);
        }
        assert!(merged(vec![(true, shared())])[0].shared);
    }

    #[test]
    fn a_secret_goes_unencrypted_to_this_machine_only() {
        for address in [
            "https://git.example.org/a.git",
            "git@git.example.org:a.git",
            "http://127.0.0.1:80/a.git",
            "http://localhost:3000",
            "http://[::1]:3000",
        ] {
            assert!(is_safe(address), "{address}");
        }
        for address in [
            "http://git.example.org/a.git",
            "HTTP://git.example.org:3000",
            "http://127.0.0.1@git.example.org",
            "http://127.0.0.1.example.org",
            "http://10.0.0.1",
        ] {
            assert!(!is_safe(address), "{address}");
        }
    }
}
