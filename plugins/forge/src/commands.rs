// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `login`, `logout` and `accounts`.

use joy_plugin_sdk::config;
use joy_plugin_sdk::context::{self, Presence};
use joy_plugin_sdk::nodes::{to_json, Node, Scalar};
use joy_plugin_sdk::plugin::{Command, Field, FieldScope};
use joy_plugin_sdk::{ui, Error};

use crate::accounts::{self, Kept, Tokens};
use crate::address::server_address;
use crate::manifest::SERVER;
use crate::oauth::{self, Grant};
use crate::pick;
use crate::refused::{Answer, Refused, Why};
use crate::remote::{handles, servers};
use crate::site::{Site, Target};
use crate::tools::{self, Login};
use crate::Forge;

const ACCOUNT: &str = "account";

pub fn list() -> Vec<Command> {
    let arg = |key: &str, label: &str| Field {
        key: key.to_string(),
        label: label.to_string(),
        kind: "text".to_string(),
        scope: FieldScope::User,
        personal: false,
        required: false,
        secret: false,
        default_value: None,
    };
    let command = |name: &str, summary: &str, args| Command {
        name: name.to_string(),
        summary: summary.to_string(),
        args,
    };
    let server = || arg(SERVER, "Server");
    let account = || arg(ACCOUNT, "Account");
    vec![
        command("login", "Sign in to a server", vec![server(), account()]),
        command("logout", "Sign out of a server", vec![server(), account()]),
        command(
            "accounts",
            "List the accounts you are signed in with",
            vec![],
        ),
    ]
}

pub fn run<F: Forge>(command: &str, args: &[(String, String)]) -> Result<String, Error> {
    let arg = |name: &str| {
        args.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim())
            .filter(|value| !value.is_empty())
    };
    let node = match command {
        "login" => Node::text(login::<F>(arg(SERVER), arg(ACCOUNT))?),
        "logout" => Node::text(logout::<F>(arg(SERVER), arg(ACCOUNT))?),
        "accounts" => list_accounts::<F>()?,
        other => return Err(Error::NotFound(format!("there is no command {other}"))),
    };
    Ok(to_json(&node))
}

/// The named server, else the one of the project, else the one everybody uses,
/// else the only one in the settings.
fn server<F: Forge>(named: Option<&str>) -> Answer<Site> {
    let address = match named {
        Some(named) => Some(
            server_address(named)
                .ok_or_else(|| Refused::new(Why::Invalid, format!("{named:?} is no server")))?,
        ),
        None => context::remotes()
            .into_iter()
            .find(|url| handles::<F>(url))
            .or_else(|| F::KNOWN.first().map(|known| known.address.to_string()))
            .or_else(|| match config::servers().as_slice() {
                [only] => Some(only.address.clone()),
                _ => None,
            }),
    };
    let address = address
        .ok_or_else(|| Refused::new(Why::Invalid, format!("name the {} server", F::DISPLAY)))?;
    Ok(Target::of::<F>(&address)?.site)
}

fn login<F: Forge>(named: Option<&str>, expected: Option<&str>) -> Answer<String> {
    if context::current().presence != Presence::Person {
        return Err(Refused::new(Why::Denied, "only a person signs in"));
    }
    let site = server::<F>(named)?;
    let grant = match &site.client_id {
        Some(client_id) => {
            let extra = F::authorize_with(expected);
            let extra: Vec<(&str, &str)> = extra
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            oauth::sign_in(&site, client_id, &extra)?
        }
        None => by_hand::<F>(&site)?,
    };
    let who = F::user(&site.api::<F>(Some(&grant.tokens.access)))?;
    let mut account = Kept {
        id: who.account.id,
        login: who.account.login,
        name: who.account.name,
        scopes: grant.scopes,
        client_id: site.client_id.clone(),
        refused: None,
    };
    if let Some(expected) = expected.filter(|expected| !account.is(expected)) {
        if let Some(client_id) = &site.client_id {
            F::revoke(&site, client_id, &grant.tokens);
        }
        return Err(Refused::new(
            Why::Denied,
            format!(
                "{} signed in as {}, not as {expected}",
                site.name, account.login
            ),
        ));
    }
    if account.scopes.is_empty() {
        account.scopes = match (who.scopes, &site.client_id) {
            (Some(scopes), _) => scopes,
            (None, Some(_)) => oauth::scopes(&site.scopes),
            (None, None) => Vec::new(),
        };
    }
    let done = format!("Signed in to {} as {}.", site.name, account.login);
    accounts::sign_in(&site.address, account, &grant.tokens)?;
    pick::forget(&site);
    Ok(done)
}

/// Where joy has no app registration the person hands over an access token.
fn by_hand<F: Forge>(site: &Site) -> Answer<Grant> {
    let token = ui::ask(&format!("Access token for {}", site.name), true)
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| {
            Refused::new(
                Why::SignIn,
                format!(
                    "Joy is not registered at {}: set its client ID with `joy {} config`, \
                     or enter an access token",
                    site.name,
                    F::ID
                ),
            )
        })?;
    Ok(Grant {
        tokens: Tokens {
            access: token,
            ..Tokens::default()
        },
        scopes: Vec::new(),
    })
}

fn logout<F: Forge>(named: Option<&str>, account: Option<&str>) -> Answer<String> {
    if context::current().presence == Presence::Ai {
        return Err(Refused::new(Why::Denied, "an AI signs nobody out"));
    }
    let site = server::<F>(named)?;
    let own = accounts::kept(&site.address);
    let wanted = |kept: &&Kept| account.is_none_or(|account| kept.is(account));
    let fitting: Vec<&Kept> = own.iter().filter(wanted).collect();
    match fitting.as_slice() {
        [] => Ok(held_elsewhere::<F>(&site, account)),
        [kept] => {
            let tokens = accounts::sign_out(&site.address, &kept.id)?;
            pick::forget(&site);
            let client_id = kept.client_id.as_deref().or(site.client_id.as_deref());
            if let (Some(tokens), Some(client_id)) = (tokens, client_id) {
                F::revoke(&site, client_id, &tokens);
            }
            Ok(match kept.login.as_str() {
                "" => format!("Signed out of {}.", site.name),
                login => format!("Signed out of {} as {login}.", site.name),
            })
        }
        several => Err(Refused::new(
            Why::Invalid,
            format!(
                "several accounts are signed in to {}, name one of them: {}",
                site.name,
                logins(several)
            ),
        )),
    }
}

fn logins(accounts: &[&Kept]) -> String {
    let logins: Vec<&str> = accounts.iter().map(|kept| kept.login.as_str()).collect();
    logins.join(", ")
}

/// The one sentence about a sign-in that is not joy's to end.
fn held_elsewhere<F: Forge>(site: &Site, account: Option<&str>) -> String {
    let wanted =
        |login: &Login| account.is_none_or(|account| login.login.eq_ignore_ascii_case(account));
    let tool = tools::logins_at::<F>(site).into_iter().find(wanted);
    match (tool, tools::from_env::<F>(site)) {
        (Some(login), _) => {
            let holds = format!(
                "{} holds the sign-in of {} to {}",
                F::TOOL,
                login.login,
                site.name
            );
            match F::tool_sign_out(&login) {
                Some(command) => format!("{holds}; `{command}` ends it."),
                None => format!("{holds} and ends it."),
            }
        }
        (None, Some((name, _))) if account.is_none() => {
            format!("The variable {name} holds the sign-in to {}.", site.name)
        }
        _ => format!("Nobody is signed in to {}.", site.name),
    }
}

fn list_accounts<F: Forge>() -> Answer<Node> {
    let mut addresses = servers::<F>();
    for server in config::servers() {
        let address = server_address(&server.address);
        addresses.extend(address.filter(|address| !addresses.contains(address)));
    }
    let from_tool = tools::logins::<F>();
    let mut rows: Vec<Vec<Scalar>> = Vec::new();
    for address in addresses {
        let Target { site, .. } = Target::of::<F>(&address)?;
        let mut row = |login: &str, by: &str| {
            rows.push(vec![login.into(), site.name.as_str().into(), by.into()]);
        };
        for kept in accounts::kept(&address) {
            row(&kept.login, "joy");
        }
        if let Some((name, _)) = tools::from_env::<F>(&site) {
            row("", name);
        }
        for login in from_tool.iter().filter(|login| login.address == address) {
            row(&login.login, F::TOOL);
        }
    }
    Ok(match rows.is_empty() {
        true => Node::text(format!("Nobody is signed in to {}.", F::DISPLAY)),
        false => Node::table(
            "Accounts",
            &["Account", "Server", "Signed in with"],
            rows,
            "plain",
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_in_and_out_takes_a_server_and_an_account() {
        for command in list().iter().filter(|command| command.name != "accounts") {
            let keys: Vec<&str> = command.args.iter().map(|arg| arg.key.as_str()).collect();
            assert_eq!(keys, [SERVER, ACCOUNT], "{}", command.name);
            assert!(command.args.iter().all(|arg| !arg.required));
        }
    }
}
