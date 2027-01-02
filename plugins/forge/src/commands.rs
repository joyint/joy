// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `login`, `logout` and `accounts`.

use joy_plugin_sdk::config;
use joy_plugin_sdk::context::{self, Presence};
use joy_plugin_sdk::nodes::{to_json, Node, Scalar};
use joy_plugin_sdk::plugin::{arg, command, Command};
use joy_plugin_sdk::remote::Access;
use joy_plugin_sdk::{ui, Error};

use crate::accounts::{self, Kept, Tokens};
use crate::address::server_address;
use crate::manifest::SERVER;
use crate::oauth::{self, Grant, Step};
use crate::pick::{self, Holder};
use crate::refused::{Answer, Refused, Why};
use crate::remote::{asked_who, handles, servers, JOY};
use crate::say;
use crate::site::{Site, Target};
use crate::tools::{self, Login};
use crate::Forge;

const ACCOUNT: &str = "account";
const FOR: &str = "for";
const TOKEN_STDIN: &str = "token-stdin";
const ALL: &str = "all";
/// The login to offer at the server; another one may still sign in.
const SUGGEST: &str = "suggest";
/// Whether the server shows the choice of accounts.
const CHOOSE: &str = "choose";
/// Opens the browser and ends, without waiting for the person.
const START: &str = "start";
/// The query the browser came back with after `start`.
const RETURNED: &str = "returned";

/// What a sign-in can be for.
const USES: [(&str, Access); 4] = [
    ("read", Access::Read),
    ("write", Access::Write),
    ("create", Access::Create),
    ("release", Access::Release),
];

pub fn list<F: Forge>() -> Vec<Command> {
    let command = |name: &str, args| command(F::texts(), name, args);
    vec![
        command(
            "login",
            vec![
                arg(SERVER),
                arg(ACCOUNT),
                arg(FOR).choice().default("write"),
                arg(TOKEN_STDIN).secret(),
            ],
        ),
        command("logout", vec![arg(SERVER), arg(ACCOUNT), arg(ALL).bool()]),
        command("accounts", vec![]),
    ]
}

/// The values an argument takes, each with its description.
pub fn choices(key: &str) -> Vec<(String, String)> {
    match key {
        FOR => USES
            .iter()
            .map(|(word, _)| (word.to_string(), String::new()))
            .collect(),
        _ => Vec::new(),
    }
}

fn use_of(word: Option<&str>) -> Answer<Access> {
    let Some(word) = word else {
        return Ok(Access::Write);
    };
    USES.iter()
        .find(|(known, _)| *known == word)
        .map(|(_, access)| *access)
        .ok_or_else(|| {
            Refused::new(
                Why::Invalid,
                format!("a sign-in is for read, write, create or release, not for {word:?}"),
            )
        })
}

pub fn run<F: Forge>(command: &str, args: &[(String, String)]) -> Result<String, Error> {
    let arg = |name: &str| {
        args.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim())
            .filter(|value| !value.is_empty())
    };
    let node = match command {
        "login" => login::<F>(&SignIn {
            server: arg(SERVER),
            account: arg(ACCOUNT),
            access: use_of(arg(FOR))?,
            token: arg(TOKEN_STDIN),
            suggest: arg(SUGGEST),
            choose: arg(CHOOSE).map(|choose| choose == "true"),
            step: step(args)?,
        })?,
        "logout" => logout::<F>(arg(SERVER), arg(ACCOUNT), arg(ALL) == Some("true"))?,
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

/// What somebody asked `login` for.
struct SignIn<'a> {
    server: Option<&'a str>,
    account: Option<&'a str>,
    access: Access,
    /// A token to keep instead of a sign-in in the browser.
    token: Option<&'a str>,
    suggest: Option<&'a str>,
    choose: Option<bool>,
    step: Step<'a>,
}

fn step(args: &[(String, String)]) -> Answer<Step<'_>> {
    let arg = |name: &str| {
        args.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    match (arg(START) == Some("true"), arg(RETURNED)) {
        (false, None) => Ok(Step::Whole),
        (true, None) => Ok(Step::Start),
        (false, Some(query)) => Ok(Step::Returned(query)),
        (true, Some(_)) => Err(Refused::new(
            Why::Invalid,
            "a sign-in is started or goes on, not both",
        )),
    }
}

/// The scopes in the settings of a server, else those the use needs.
fn scopes_at<F: Forge>(site: &Site, access: Access) -> &str {
    match &site.scopes {
        Some(scopes) => scopes,
        None => F::scopes(access),
    }
}

fn login<F: Forge>(asked: &SignIn) -> Answer<Node> {
    let expected = asked.account;
    match context::current().presence {
        Presence::Person => {}
        Presence::Background if asked.token.is_some() => {}
        Presence::Background => {
            return Err(Refused::new(
                Why::SignIn,
                format!(
                    "signing in needs a person at this machine; run it in a terminal, or keep \
                     a token with `joy {} login --token-stdin`",
                    F::ID
                ),
            ))
        }
        Presence::Ai => {
            return Err(Refused::new(
                Why::SignIn,
                "signing in needs a person at this machine; this process works for an AI",
            ))
        }
    }
    let site = server::<F>(asked.server)?;
    let scopes = scopes_at::<F>(&site, asked.access);
    let client_id = site.client_id.as_deref().filter(|_| asked.token.is_none());
    let grant = match (asked.token, client_id) {
        (Some(token), _) => by_token(token),
        (None, Some(client_id)) => {
            if let (Access::Read, Some(note), Step::Whole | Step::Start) =
                (asked.access, F::READS, asked.step)
            {
                say(note.to_string());
            }
            let extra = F::authorize_with(asked.suggest.or(expected), asked.choose);
            let extra: Vec<(&str, &str)> = extra
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            match oauth::sign_in(&site, client_id, scopes, &extra, asked.step)? {
                Some(grant) => grant,
                None => {
                    return Ok(Node::text(format!(
                        "The sign-in to {} has started.",
                        site.name
                    )))
                }
            }
        }
        (None, None) if asked.step == Step::Whole => by_hand::<F>(&site)?,
        (None, None) => return Err(not_registered::<F>(&site)),
    };
    let who = F::user(&site.api::<F>(Some(&grant.tokens.access)));
    let who = match client_id {
        Some(_) => who?,
        None => who.map_err(|refused| not_kept::<F>(&site, refused))?,
    };
    let mut account = Kept {
        id: who.account.id,
        login: who.account.login,
        name: who.account.name,
        scopes: grant.scopes,
        client_id: client_id.map(str::to_string),
        refused: None,
    };
    if let Some(expected) = expected.filter(|expected| !account.is(expected)) {
        if let Some(client_id) = client_id {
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
        account.scopes = match (who.scopes, client_id) {
            (Some(scopes), _) => scopes,
            (None, Some(_)) => oauth::scopes(scopes),
            (None, None) => Vec::new(),
        };
    }
    let done = format!("Signed in to {} as {}.", site.name, account.login);
    let source = match client_id {
        Some(_) => "browser",
        None => "token",
    };
    let login = account.login.clone();
    accounts::sign_in(&site.address, account, &grant.tokens)?;
    pick::forget(&site);
    Ok(Node::group(
        "Sign-in",
        vec![
            Node::text(done),
            Node::value("State", "signed-in"),
            Node::value("Login", login),
            Node::value("Source", source),
            Node::value("Stored in", JOY),
        ],
    ))
}

/// Where joy has no app registration the person hands over an access token.
fn by_hand<F: Forge>(site: &Site) -> Answer<Grant> {
    let token = ui::ask(&format!("Access token for {}", site.name), true)
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
        .ok_or_else(|| not_registered::<F>(site))?;
    Ok(by_token(&token))
}

fn not_registered<F: Forge>(site: &Site) -> Refused {
    let shipped = F::CLIENT_IDS
        .iter()
        .any(|(address, _)| *address == site.address);
    let message = match shipped {
        true => format!(
            "Joy is not set up for {} yet: an administrator has to set its client ID first",
            site.name
        ),
        false => format!(
            "Joy is not registered at {0}: set its client ID with `joy {1} config set \
             client-id <CLIENT_ID> --server {2}`, or enter an access token",
            site.name,
            F::ID,
            site.address
        ),
    };
    Refused::new(Why::SignIn, message)
}

fn by_token(token: &str) -> Grant {
    Grant {
        tokens: Tokens {
            access: token.to_string(),
            ..Tokens::default()
        },
        scopes: Vec::new(),
    }
}

/// Why a token somebody handed over is not kept.
fn not_kept<F: Forge>(site: &Site, refused: Refused) -> Refused {
    let message = match refused.why {
        Why::SignIn => format!("{} did not accept this token", F::DISPLAY),
        Why::Unreachable | Why::TooMany => format!(
            "{} could not be reached, so this {} token was neither checked nor stored ({})",
            site.name,
            F::DISPLAY,
            refused.message
        ),
        _ => return refused,
    };
    Refused { message, ..refused }
}

fn logout<F: Forge>(named: Option<&str>, account: Option<&str>, all: bool) -> Answer<Node> {
    if context::current().presence == Presence::Ai {
        return Err(Refused::new(Why::Unavailable, "an AI signs nobody out"));
    }
    match (named, all) {
        (Some(_), false) => Ok(Node::text(sign_out::<F>(server::<F>(named)?, account)?)),
        (None, true) => {
            let mut said = Vec::new();
            for address in addresses::<F>() {
                let site = Target::of::<F>(&address)?.site;
                if !accounts::kept(&site.address).is_empty() || is_held_elsewhere::<F>(&site) {
                    said.push(Node::text(sign_out::<F>(site, account)?));
                }
            }
            Ok(match said.is_empty() {
                true => Node::text(format!("Nobody is signed in to {}.", F::DISPLAY)),
                false => Node::Group {
                    label: None,
                    children: said,
                    view: None,
                },
            })
        }
        (Some(_), true) => Err(Refused::new(
            Why::Invalid,
            "name a server or every server, not both",
        )),
        (None, false) => Err(Refused::new(
            Why::Invalid,
            "signing out needs a server: name it with --server, or pass --all to sign out \
             everywhere",
        )),
    }
}

/// Every server the plugin knows, is signed in to or has in its settings.
fn addresses<F: Forge>() -> Vec<String> {
    let mut addresses = servers::<F>();
    for server in config::servers() {
        let address = server_address(&server.address);
        addresses.extend(address.filter(|address| !addresses.contains(address)));
    }
    addresses
}

fn is_held_elsewhere<F: Forge>(site: &Site) -> bool {
    tools::from_env::<F>(site).is_some() || !tools::logins_at::<F>(site).is_empty()
}

fn sign_out<F: Forge>(site: Site, account: Option<&str>) -> Answer<String> {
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
    let addresses = addresses::<F>();
    let from_tool = tools::logins::<F>();
    let mut rows: Vec<Vec<Scalar>> = Vec::new();
    for address in addresses {
        let Target { site, .. } = Target::of::<F>(&address)?;
        let mut row = |login: &str, by: &str| {
            rows.push(vec![login.into(), site.name.as_str().into(), by.into()]);
        };
        let asked = |holder| asked_who::<F>(&site, holder).map(|account| account.login);
        for kept in accounts::kept(&address) {
            let login = match kept.is_known() {
                true => kept.login,
                false => asked(Holder::Own(kept.clone())).unwrap_or(kept.login),
            };
            row(&login, JOY);
        }
        if let Some((name, _)) = tools::from_env::<F>(&site) {
            row(&asked(Holder::Env(name)).unwrap_or_default(), name);
        }
        for login in from_tool.iter().filter(|login| login.address == address) {
            row(&login.login, F::TOOL);
        }
    }
    Ok(match rows.is_empty() {
        true => Node::text(format!("Nobody is signed in to {}.", F::DISPLAY)),
        false => Node::table(
            "Accounts",
            &["Account", "Server", "Stored in"],
            rows,
            "plain",
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::target;
    use crate::testing::Sample;

    #[test]
    fn signing_in_and_out_takes_its_options() {
        let commands = list::<Sample>();
        let keys = |name: &str| -> Vec<&str> {
            let command = commands.iter().find(|command| command.name == name);
            let args = &command.unwrap().args;
            assert!(args.iter().all(|arg| !arg.required), "{name}");
            args.iter().map(|arg| arg.key.as_str()).collect()
        };
        assert_eq!(keys("login"), [SERVER, ACCOUNT, FOR, TOKEN_STDIN]);
        assert_eq!(keys("logout"), [SERVER, ACCOUNT, ALL]);
    }

    #[test]
    fn a_sign_in_is_done_whole_unless_a_step_is_named() {
        let of = |args: &[(&str, &str)]| {
            let args: Vec<_> = args
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            match step(&args) {
                Ok(Step::Whole) => "whole".to_string(),
                Ok(Step::Start) => "start".to_string(),
                Ok(Step::Returned(query)) => format!("returned {query}"),
                Err(refused) => refused.message,
            }
        };
        assert_eq!(of(&[]), "whole");
        assert_eq!(of(&[("start", "false")]), "whole");
        assert_eq!(of(&[("start", "true")]), "start");
        assert_eq!(of(&[("returned", "code=c")]), "returned code=c");
        assert_eq!(of(&[("returned", "")]), "returned ");
        assert_eq!(
            of(&[("start", "true"), ("returned", "code=c")]),
            "a sign-in is started or goes on, not both"
        );
    }

    #[test]
    fn the_scopes_in_the_settings_are_asked_for_as_they_are() {
        let mut site = target::<Sample>("https://git.example.com", &[])
            .unwrap()
            .site;
        for (_, access) in USES {
            site.scopes = None;
            assert_eq!(scopes_at::<Sample>(&site, access), Sample::scopes(access));
            for set in [
                "repo workflow user:email",
                "api",
                "write:user write:repository",
            ] {
                site.scopes = Some(set.to_string());
                assert_eq!(scopes_at::<Sample>(&site, access), set);
            }
        }
    }

    #[test]
    fn a_sign_in_is_to_write_unless_another_use_is_named() {
        assert_eq!(use_of(None).unwrap(), Access::Write);
        for (word, access) in USES {
            assert_eq!(use_of(Some(word)).unwrap(), access);
        }
        assert_eq!(use_of(Some("admin")).unwrap_err().why, Why::Invalid);
    }

    #[test]
    fn a_token_that_was_not_checked_is_not_called_refused() {
        let site = target::<Sample>("forge.example.com", &[]).unwrap().site;
        let told = |why| not_kept::<Sample>(&site, Refused::new(why, "no route")).message;
        assert_eq!(told(Why::SignIn), "Sample did not accept this token");
        let offline = told(Why::Unreachable);
        assert!(offline.contains("neither checked nor stored"), "{offline}");
        assert!(!offline.contains("did not accept"), "{offline}");
    }

    #[test]
    fn a_missing_client_id_says_who_sets_it_and_how() {
        let shipped = crate::site::target::<Sample>("https://forge.example.com/a/b.git", &[]);
        let said = not_registered::<Sample>(&shipped.unwrap().site).message;
        assert!(said.contains("an administrator has to set"), "{said}");
        let own = crate::site::target::<Sample>("https://git.example.org/a/b.git", &[]);
        let said = not_registered::<Sample>(&own.unwrap().site).message;
        let command =
            "joy sample config set client-id <CLIENT_ID> --server https://git.example.org";
        assert!(said.contains(command), "{said}");
    }
}
