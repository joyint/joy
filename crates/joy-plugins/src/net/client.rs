// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! joy's HTTP client: the proxy and the certificates are joy's own decision.

use std::net::IpAddr;

use ureq::config::{Config, ConfigBuilder};
use ureq::typestate::AgentScope;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use super::trust::{self, Trust};

/// A client that goes through `proxy`, or directly without one. The proxy
/// variables of the environment are not read here. A 4xx is an answer, not an
/// error.
pub fn agent(
    proxy: Option<&str>,
    trust: &Trust,
    more: impl FnOnce(ConfigBuilder<AgentScope>) -> ConfigBuilder<AgentScope>,
) -> Result<ureq::Agent, String> {
    Ok(config(proxy, trust, more)?.new_agent())
}

/// The same client, which connects to no address inside a private network.
pub(super) fn outside_agent(
    trust: &Trust,
    more: impl FnOnce(ConfigBuilder<AgentScope>) -> ConfigBuilder<AgentScope>,
) -> Result<ureq::Agent, String> {
    Ok(ureq::Agent::with_parts(
        config(None, trust, more)?,
        DefaultConnector::default(),
        OutsideResolver(DefaultResolver::default()),
    ))
}

fn config(
    proxy: Option<&str>,
    trust: &Trust,
    more: impl FnOnce(ConfigBuilder<AgentScope>) -> ConfigBuilder<AgentScope>,
) -> Result<Config, String> {
    let proxy = match proxy {
        Some(url) => Some(
            ureq::Proxy::new(url)
                .map_err(|e| format!("joy cannot use the proxy {}: {e}", without_userinfo(url)))?,
        ),
        None => None,
    };
    let config = Config::builder()
        .proxy(proxy)
        .http_status_as_error(false)
        .tls_config(tls_config(trust)?);
    Ok(more(config).build())
}

fn tls_config(trust: &Trust) -> Result<ureq::tls::TlsConfig, String> {
    let roots = match trust {
        Trust::Platform => ureq::tls::RootCerts::PlatformVerifier,
        Trust::Files { bundle, dir } => {
            let certs: Vec<ureq::tls::Certificate<'static>> =
                trust::certificates(bundle.as_deref(), dir.as_deref())?
                    .iter()
                    .map(|der| ureq::tls::Certificate::from_der(der).to_owned())
                    .collect();
            ureq::tls::RootCerts::new_with_certs(&certs)
        }
    };
    Ok(ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(roots)
        .build())
}

fn without_userinfo(url: &str) -> String {
    match (url.split_once("://"), url.rsplit_once('@')) {
        (Some((scheme, _)), Some((_, host))) => format!("{scheme}://{host}"),
        (None, Some((_, host))) => host.to_string(),
        _ => url.to_string(),
    }
}

pub(super) const INSIDE: &str = "the address lies inside a private network";

#[derive(Debug)]
struct OutsideResolver(DefaultResolver);

impl Resolver for OutsideResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let found = self.0.resolve(uri, config, timeout)?;
        let mut outside = self.empty();
        for address in found.iter().filter(|a| !is_inside(a.ip())) {
            outside.push(*address);
        }
        if outside.is_empty() {
            return Err(ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                INSIDE,
            )));
        }
        Ok(outside)
    }
}

/// Whether an address belongs to this machine or a private network, also when
/// an IPv6 address carries it.
pub(super) fn is_inside(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_multicast()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (18..20).contains(&b))
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            let v4 = |high: u16, low: u16| {
                let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
                is_inside(IpAddr::from([a, b, c, d]))
            };
            match s {
                [0, 0, 0, 0, 0, 0xffff, high, low] | [0, 0, 0, 0, 0, 0, high, low] => v4(high, low),
                [0x64, 0xff9b, 0, 0, 0, 0, high, low] => v4(high, low),
                [0x64, 0xff9b, 1, ..] => true,
                [0x2002, high, low, ..] => v4(high, low),
                _ => {
                    ip.is_multicast()
                        || (s[0] & 0xfe00) == 0xfc00
                        || (s[0] & 0xffc0) == 0xfe80
                        || (s[0] & 0xffc0) == 0xfec0
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_addresses_are_inside_in_every_spelling() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "::",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "2002:a00:1::",
        ] {
            assert!(is_inside(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "93.184.216.34",
            "2606:2800:220:1::1",
            "::ffff:93.184.216.34",
        ] {
            assert!(!is_inside(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_proxy_that_cannot_be_used_is_named_without_its_password() {
        let error = agent(
            Some("ftp://anna:secret@proxy.example.com"),
            &Trust::Platform,
            |c| c,
        )
        .unwrap_err();
        assert!(!error.contains("secret"), "{error}");
    }
}
