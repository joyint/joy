// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The sign-ins another tool on this machine holds, and tokens in the
//! environment.

use joy_plugin_sdk::Error;
use joy_plugin_sdk::{context, exec};

use crate::accounts;
use crate::address::{server_address, Place};
use crate::site::Site;
use crate::Forge;

/// A sign-in of another tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    /// The server's web address.
    pub address: String,
    pub login: String,
    /// What the other tool calls the sign-in, where it has a name for it.
    pub name: Option<String>,
}

impl Login {
    pub fn new(server: &str, login: &str) -> Option<Login> {
        let login = login.trim();
        if login.is_empty() {
            return None;
        }
        Some(Login {
            address: server_address(server)?,
            login: login.to_string(),
            name: None,
        })
    }

    pub fn named(mut self, name: Option<String>) -> Login {
        self.name = name.filter(|name| !name.is_empty());
        self
    }

    /// The server as the other tool names it.
    pub fn host(&self) -> String {
        Place::parse(&self.address).map_or_else(String::new, |place| place.name())
    }
}

/// Everything the other tool is signed in to; nothing where it is missing or
/// may not be asked.
pub fn logins<F: Forge>() -> Vec<Login> {
    F::tool_logins().unwrap_or_default()
}

pub fn logins_at<F: Forge>(site: &Site) -> Vec<Login> {
    let mut logins = logins::<F>();
    logins.retain(|login| login.address == site.address);
    logins
}

/// The first variable that holds a token for this server.
pub fn from_env<F: Forge>(site: &Site) -> Option<(&'static str, String)> {
    let host = Place::parse(&site.address)?.host;
    let found = F::env(&host).iter().find_map(|name| {
        let token = std::env::var(name).ok()?;
        let token = token.trim();
        (!token.is_empty()).then(|| (*name, token.to_string()))
    })?;
    belongs::<F>(site).then_some(found)
}

/// Whether the person works with this server: the plugin knows it, or it is in
/// the settings, in a sign-in or among the project's remotes.
fn belongs<F: Forge>(site: &Site) -> bool {
    let on_site = |url: &String| {
        Place::parse(&site.address)
            .zip(Place::parse(url))
            .is_some_and(|(base, place)| place.below(&base).is_some())
    };
    site.listed
        || accounts::addresses().contains(&site.address)
        || context::remotes().iter().any(on_site)
        || !logins_at::<F>(site).is_empty()
}

/// Asks a credential helper the way Git does, and answers the password.
pub fn ask_helper(command: &str, login: &Login) -> Result<Option<String>, Error> {
    let question = format!("protocol=https\nhost={}\n\n", login.host());
    let answer = exec::run(command, &[], Some(&question))?;
    Ok(password(&answer))
}

fn password(answer: &str) -> Option<String> {
    answer
        .lines()
        .find_map(|line| line.trim_end().strip_prefix("password="))
        .filter(|password| !password.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_keeps_its_servers_web_address() {
        let login = Login::new("git.example.com:8443", " anna ").unwrap();
        assert_eq!(login.address, "https://git.example.com:8443");
        assert_eq!(login.host(), "git.example.com:8443");
        assert_eq!(login.login, "anna");
        assert_eq!(Login::new("git.example.com", ""), None);
    }

    #[test]
    fn a_helpers_password_is_the_token() {
        let answer = "protocol=https\nusername=oauth2\npassword=s3cr3t\n";
        assert_eq!(password(answer).as_deref(), Some("s3cr3t"));
        assert_eq!(password("quit=1\n"), None);
    }
}
