// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Lists the open items of a project and sends them to a server.

use joy_plugin_sdk::nodes::{to_json, Node};
use joy_plugin_sdk::plugin::*;
use joy_plugin_sdk::project::Item;
use joy_plugin_sdk::{config, http, project, secrets, texts, ui, Error};

const LIMIT: usize = 10;

struct Digest;

impl Plugin for Digest {
    fn describe() -> Manifest {
        Manifest {
            id: "digest".into(),
            display: "Digest".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            summary: texts!().summary(),
            rights: Rights {
                hosts: vec![Host::Setting("server".into())],
                items: ItemRights::READ,
                ..no_rights()
            },
        }
    }

    fn commands() -> Vec<Command> {
        let command = |name: &str, args| Command {
            name: name.into(),
            summary: texts!().command(name),
            args,
        };
        let kind = field("type", texts!().arg("show", "type"), "choice");
        vec![
            command("show", vec![kind]),
            command("login", vec![]),
            command("logout", vec![]),
            command("send", vec![]),
        ]
    }

    fn settings() -> Vec<Field> {
        vec![
            field("server", texts!().setting("server"), "server"),
            Field {
                default_value: Some(LIMIT.to_string()),
                ..field("limit", texts!().setting("limit"), "number")
            },
        ]
    }

    fn choices(key: String, _: Option<String>) -> Result<Vec<(String, String)>, Error> {
        let values: &[&str] = match key.as_str() {
            "type" => &["story", "task", "bug"],
            _ => &[],
        };
        let label = |value: &&str| (value.to_string(), texts!().choice(&key, value));
        Ok(values.iter().map(label).collect())
    }

    fn check(key: String, value: String) -> Result<(), Error> {
        match key.as_str() {
            "limit" => limit(Some(value)).map(|_| ()),
            _ => Ok(()),
        }
    }

    fn run(command: String, args: Vec<(String, String)>) -> Result<String, Error> {
        let arg = |name: &str| args.iter().find(|(key, _)| key == name).map(|(_, v)| v);
        let node = match command.as_str() {
            "show" => show(arg("type"))?,
            "login" => login()?,
            "logout" => logout()?,
            "send" => send()?,
            other => return Err(Error::NotFound(format!("there is no command {other}"))),
        };
        Ok(to_json(&node))
    }
}

fn show(kind: Option<&String>) -> Result<Node, Error> {
    let mut items = open_items()?;
    items.retain(|item| kind.is_none_or(|kind| item.kind == *kind));
    let all = items.len();
    items.truncate(limit(config::get("limit"))?);
    let rows = items
        .into_iter()
        .map(|item| vec![item.id.into(), item.title.into(), item.status.into()])
        .collect();
    let table = Node::table("Items", &["ID", "Title", "Status"], rows, "plain");
    Ok(Node::group("Digest", vec![Node::value("Open", all), table]))
}

fn login() -> Result<Node, Error> {
    let server = server()?;
    let token = ui::ask(&format!("Access token for {server}:"), true)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| Error::Invalid("no token was entered".into()))?;
    let scope = secrets::Scope::User;
    secrets::set(scope, &server, secrets::ACCESS_TOKEN, Some(&token))?;
    Ok(Node::text(format!("The token for {server} is stored.")))
}

fn logout() -> Result<Node, Error> {
    let server = server()?;
    secrets::set(secrets::Scope::User, &server, secrets::ACCESS_TOKEN, None)?;
    Ok(Node::text(format!("The token for {server} is removed.")))
}

fn send() -> Result<Node, Error> {
    let server = server()?;
    let token = secrets::get(secrets::Scope::User, &server, secrets::ACCESS_TOKEN)?
        .ok_or_else(|| Error::NeedsSignIn("run `joy digest login` first".into()))?;
    let titles: Vec<String> = open_items()?.into_iter().map(|item| item.title).collect();
    let answer = http::post(format!("{server}/digest"))
        .bearer(&token)
        .json(&serde_json::json!({ "open": titles }))?
        .send()?;
    match answer.status {
        200..=299 => Ok(Node::text(format!("Sent {} items.", titles.len()))),
        401 => Err(Error::NeedsSignIn(format!("{server} refuses the token"))),
        status => Err(Error::Failed(format!("{server} answered {status}"))),
    }
}

fn open_items() -> Result<Vec<Item>, Error> {
    let mut items = project::items()?;
    items.retain(|item| !matches!(item.status.as_str(), "closed" | "deferred"));
    Ok(items)
}

fn server() -> Result<String, Error> {
    config::get("server")
        .map(|address| address.trim_end_matches('/').to_string())
        .ok_or_else(|| Error::Invalid("set a server with `joy digest config set server`".into()))
}

fn limit(set: Option<String>) -> Result<usize, Error> {
    let Some(text) = set else { return Ok(LIMIT) };
    match text.trim().parse() {
        Ok(number) if number > 0 => Ok(number),
        _ => Err(Error::Invalid(format!("{text} is no number of items"))),
    }
}

fn field(key: &str, label: String, kind: &str) -> Field {
    Field {
        key: key.into(),
        label,
        kind: kind.into(),
        scope: FieldScope::User,
        personal: true,
        required: false,
        secret: false,
        default_value: None,
    }
}

joy_plugin_sdk::export_plugin!(Digest);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_is_a_number_above_zero() {
        assert_eq!(limit(None).unwrap(), LIMIT);
        assert_eq!(limit(Some("3".into())).unwrap(), 3);
        assert!(limit(Some("0".into())).is_err());
        assert!(limit(Some("many".into())).is_err());
    }

    #[test]
    fn the_texts_are_complete_in_every_language() {
        for texts in [
            include_str!("../texts.json"),
            include_str!("../texts.de.json"),
        ] {
            assert_eq!(texts::differences::<Digest>(texts, &["type"]), [""; 0]);
        }
    }
}
