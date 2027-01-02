// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The addresses a question comes with, taken apart.

/// Where a Git remote or a server is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// `https`, `http` or `ssh`.
    pub scheme: &'static str,
    /// Lower case, without the port.
    pub host: String,
    pub port: Option<u16>,
    /// Without slashes around it and without `.git`.
    pub path: String,
}

impl Place {
    /// A remote in any of Git's forms, or a server; a bare name means https.
    pub fn parse(text: &str) -> Option<Place> {
        let text = text.trim();
        if text.is_empty() || text.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return None;
        }
        if let Some((scheme, rest)) = text.split_once("://") {
            let scheme = match scheme.to_ascii_lowercase().as_str() {
                "https" => "https",
                "http" => "http",
                "ssh" | "git+ssh" => "ssh",
                _ => return None,
            };
            let rest = rest.split(['?', '#']).next().unwrap_or_default();
            let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
            return Place::of(scheme, authority, path);
        }
        if let Some(rest) = text.strip_prefix('[') {
            let (authority, path) = rest.split_once("]:")?;
            return Place::of("ssh", authority, path);
        }
        match text.split_once(':') {
            Some((authority, port)) if port.parse::<u16>().is_ok() && !authority.contains('@') => {
                Place::of("https", text, "")
            }
            Some((authority, path)) if !authority.contains('/') && authority.len() > 1 => {
                Place::of("ssh", authority, path)
            }
            Some(_) => None,
            None if text.starts_with(['/', '.', '~', '\\']) => None,
            None => {
                let (authority, path) = text.split_once('/').unwrap_or((text, ""));
                Place::of("https", authority, path)
            }
        }
    }

    fn of(scheme: &'static str, authority: &str, path: &str) -> Option<Place> {
        let authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port.parse().ok()?)),
            None => (authority, None),
        };
        if host.is_empty() {
            return None;
        }
        let path = path.trim_matches('/');
        Some(Place {
            scheme,
            host: host.to_ascii_lowercase(),
            port: port.filter(|port| *port != default_port(scheme)),
            path: path.strip_suffix(".git").unwrap_or(path).to_string(),
        })
    }

    /// The host as a person names it, with a port that is not the usual one.
    pub fn name(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    /// The server's own web address, without the path.
    pub fn server(&self) -> String {
        match self.scheme {
            "ssh" => format!("https://{}", self.host),
            scheme => format!("{scheme}://{}", self.name()),
        }
    }

    /// The path below `base`, `None` when this place is elsewhere. An SSH
    /// address says nothing about the web's port or directory.
    pub fn below(&self, base: &Place) -> Option<&str> {
        if self.host != base.host {
            return None;
        }
        if self.scheme == "ssh" {
            return Some(&self.path);
        }
        if (self.scheme, self.port) != (base.scheme, base.port) {
            return None;
        }
        match self.path.strip_prefix(&base.path)? {
            rest if base.path.is_empty() || rest.is_empty() => Some(rest),
            rest => rest.strip_prefix('/'),
        }
    }
}

fn default_port(scheme: &str) -> u16 {
    match scheme {
        "https" => 443,
        "http" => 80,
        _ => 22,
    }
}

/// A server's address as a credential is kept under it: with its scheme, its
/// directory, and no slash at the end.
pub fn server_address(text: &str) -> Option<String> {
    let place = Place::parse(text).filter(|place| place.scheme != "ssh")?;
    Some(match place.path.as_str() {
        "" => place.server(),
        path => format!("{}/{path}", place.server()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(text: &str) -> Place {
        Place::parse(text).unwrap_or_else(|| panic!("{text}"))
    }

    #[test]
    fn every_form_of_a_remote_names_the_same_repository() {
        for text in [
            "https://git.example.com/acme/api.git",
            "https://anna@git.example.com:443/acme/api",
            "ssh://git@git.example.com:22/acme/api.git",
            "git@GIT.example.com:acme/api.git",
            "[git@git.example.com:2222]:acme/api.git",
            "git.example.com/acme/api",
        ] {
            let place = place(text);
            assert_eq!(place.host, "git.example.com", "{text}");
            assert_eq!(place.path, "acme/api", "{text}");
            assert_eq!(place.server(), "https://git.example.com", "{text}");
        }
    }

    #[test]
    fn a_server_keeps_its_scheme_port_and_directory() {
        for (text, address) in [
            ("git.example.com", "https://git.example.com"),
            ("git.example.com:8443", "https://git.example.com:8443"),
            (
                "https://git.example.com/code/",
                "https://git.example.com/code",
            ),
            ("http://127.0.0.1:3000", "http://127.0.0.1:3000"),
        ] {
            assert_eq!(server_address(text).as_deref(), Some(address), "{text}");
        }
        assert_eq!(server_address("git@git.example.com:acme/api"), None);
    }

    #[test]
    fn what_is_on_this_machine_is_no_place() {
        for text in [
            "",
            "/srv/git/api.git",
            "../api",
            "C:/api",
            "file:///srv/x",
            "a b",
        ] {
            assert_eq!(Place::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_repository_lies_below_its_server_only() {
        let base = place("https://git.example.com/code");
        let below = |text: &str| place(text).below(&base).map(str::to_string);
        assert_eq!(
            below("https://git.example.com/code/acme/api.git").as_deref(),
            Some("acme/api")
        );
        assert_eq!(
            below("git@git.example.com:acme/api.git").as_deref(),
            Some("acme/api")
        );
        for elsewhere in [
            "https://git.example.com/codes/acme/api",
            "http://git.example.com/code/acme/api",
            "https://git.example.com:8443/code/acme/api",
            "https://git.example.com.evil.test/code/acme/api",
        ] {
            assert_eq!(below(elsewhere), None, "{elsewhere}");
        }
    }
}
