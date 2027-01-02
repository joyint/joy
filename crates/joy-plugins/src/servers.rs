// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Which web addresses a secret may go to.

/// The host of a web address that nobody can read in two ways.
fn plain_host(text: &str) -> Option<String> {
    let text = text.trim();
    let odd = |c: char| c.is_control() || c.is_whitespace() || "@\\?#".contains(c);
    if text.contains(odd) {
        return None;
    }
    let (scheme, rest) = text.split_once("://").unwrap_or(("https", text));
    if !matches!(scheme.to_ascii_lowercase().as_str(), "https" | "http") {
        return None;
    }
    let authority = rest.split('/').next().unwrap_or_default();
    let end = authority.rfind(']').map_or(0, |at| at + 1);
    let host = match authority[end..].rfind(':') {
        Some(at) => {
            let (host, port) = authority.split_at(end + at);
            port[1..].parse::<u16>().ok()?;
            host
        }
        None => authority,
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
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
        || plain_host(&format!("http://{server}")).is_some_and(|host| is_loopback(&host))
}

#[cfg(test)]
mod tests {
    use super::*;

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
