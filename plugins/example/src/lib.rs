// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Every command tries one thing and answers what came out of it.

use std::cell::Cell;

use joy_plugin_sdk::nodes::{to_json, Node};
use joy_plugin_sdk::plugin::*;
use joy_plugin_sdk::remote::*;
use joy_plugin_sdk::repositories::*;
use joy_plugin_sdk::state::{self, PluginState, State};
use joy_plugin_sdk::storage::Scope;
use joy_plugin_sdk::wake::Wake;
use joy_plugin_sdk::{config, context, exec, http, project, secrets, storage, ui, Error};

const KNOWN: &str = "https://git.example.com";

struct Example;

thread_local! {
    static CALLS: Cell<u32> = const { Cell::new(0) };
}

fn new_item(title: &str) -> project::Patch {
    project::Patch {
        kind: Some("task".into()),
        title: Some(title.into()),
        description: None,
        status: None,
        priority: None,
        parent: None,
        milestone: None,
        assignees: None,
        deps: None,
        tags: None,
        effort: None,
        version: None,
        start: None,
        until: None,
        validity: None,
    }
}

impl Plugin for Example {
    fn describe() -> Manifest {
        Manifest {
            id: "example".into(),
            display: "Example".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            summary: "Tries out what a plugin may do.".into(),
            rights: Rights {
                hosts: vec![Host::Remotes, Host::Setting("server".into())],
                items: ItemRights::READ | ItemRights::CREATE,
                commands: vec!["echo --name <name>".into()],
                env: vec!["EXAMPLE_TOKEN".into()],
                vouches_identity: true,
            },
        }
    }

    fn commands() -> Vec<Command> {
        vec![Command {
            name: "get".into(),
            summary: "Read an address".into(),
            args: vec![Argument {
                key: "url".into(),
                label: "Address".into(),
                kind: "text".into(),
                required: true,
                secret: false,
                default_value: None,
            }],
        }]
    }

    fn settings() -> Vec<Field> {
        let field = |key: &str, kind: &str, scope, personal| Field {
            key: key.into(),
            label: key.into(),
            kind: kind.into(),
            scope,
            personal,
            per_server: false,
            required: false,
            secret: false,
            default_value: None,
            built_in: Vec::new(),
        };
        let mut shipped = field("region", "text", FieldScope::Global, false);
        shipped.built_in.push(BuiltIn {
            address: None,
            value: "shipped-region".into(),
        });
        let mut client = field("client-id", "text", FieldScope::Global, false);
        client.per_server = true;
        client.built_in.push(BuiltIn {
            address: Some(KNOWN.into()),
            value: "shipped-id".into(),
        });
        vec![
            field("view", "text", FieldScope::Project, true),
            field("server", "address", FieldScope::Global, false),
            shipped,
            client,
        ]
    }

    fn choices(key: String, query: Option<String>) -> Result<Vec<(String, String)>, Error> {
        Ok(vec![(key, query.unwrap_or_default())])
    }

    fn check(_: String, value: String) -> Result<(), Error> {
        match value.as_str() {
            "wrong" => Err(Error::Invalid("this is wrong".into())),
            _ => Ok(()),
        }
    }

    fn run(command: String, args: Vec<(String, String)>) -> Result<String, Error> {
        let arg = |name: &str| {
            args.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        let text = match command.as_str() {
            "get" => {
                let answer = http::get(arg("url")).send()?;
                format!("{} {}", answer.status, answer.text())
            }
            "post" => {
                let answer = http::post(arg("url"))
                    .bearer("s3cr3t")
                    .form(&[("name", "a b")])
                    .send()?;
                format!("{} {}", answer.status, answer.text())
            }
            "env" => std::env::vars()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join(","),
            "files" => match std::fs::read_dir("/") {
                Ok(_) => "open".into(),
                Err(_) => "closed".into(),
            },
            "calls" => {
                CALLS.set(CALLS.get() + 1);
                CALLS.get().to_string()
            }
            "setting" => config::get(&arg("key")).unwrap_or_default(),
            "servers" => config::servers()
                .into_iter()
                .map(|server| server.address)
                .collect::<Vec<_>>()
                .join(","),
            "caller" => context::current().member.unwrap_or_default(),
            "offset" => context::utc_offset(0).to_string(),
            "store" => {
                storage::set(Scope::User, "note", Some(&arg("text")))?;
                storage::get(Scope::User, "note")?.unwrap_or_default()
            }
            "sign-in" => {
                secrets::set(
                    secrets::Scope::User,
                    KNOWN,
                    secrets::ACCESS_TOKEN,
                    Some(&arg("token")),
                )?;
                secrets::get(secrets::Scope::User, KNOWN, secrets::ACCESS_TOKEN)?
                    .unwrap_or_default()
            }
            "items" => project::items()?.len().to_string(),
            "encrypted" => project::encrypted_items()?.join(","),
            "create" => project::create_item(&new_item(&arg("title")), None)?.title,
            "comment" => project::add_comment("X-1", "hello", None)?.text,
            "exec" => exec::run("echo --name <name>", &[("name".into(), arg("name"))], None)?,
            "exec-other" => exec::run("echo hello", &[], None)?,
            "lock" => storage::lock(Scope::User, "one", 0).to_string(),
            "lock-and-stop" => {
                storage::lock(Scope::User, "one", 0);
                panic!("stopped on purpose")
            }
            "ask" => ui::ask(&arg("prompt"), false).unwrap_or_default(),
            "spin" => loop {
                std::hint::black_box(());
            },
            "fill" => {
                let megabytes = arg("megabytes").parse().unwrap_or_default();
                let held: Vec<Vec<u8>> = (0..megabytes).map(|_| vec![1; 1 << 20]).collect();
                std::hint::black_box(&held).len().to_string()
            }
            other => return Err(Error::NotFound(format!("there is no command {other}"))),
        };
        Ok(to_json(&Node::text(text)))
    }
}

fn server_of(url: &str) -> String {
    let end = url
        .match_indices('/')
        .nth(2)
        .map_or(url.len(), |(at, _)| at);
    url[..end].to_string()
}

fn account() -> Account {
    Account {
        id: "1".into(),
        login: "anna".into(),
        name: Some("Anna".into()),
        addresses: vec![MailAddress {
            address: "anna@example.com".into(),
            primary: true,
            verified: true,
        }],
        held_by: Some("joy".into()),
    }
}

impl Remote for Example {
    fn handles(url: String) -> bool {
        url.starts_with(KNOWN)
            || http::get(format!("{}/version", server_of(&url)))
                .send()
                .is_ok_and(|answer| answer.text() == "example")
    }

    fn servers() -> Vec<String> {
        vec![KNOWN.into()]
    }

    fn accounts(_: String) -> Result<Vec<Account>, Error> {
        Ok(vec![account()])
    }

    fn get_credential(url: String, access: Access, renew: bool) -> Result<Credential, Refusal> {
        if access == Access::Release {
            return Err(Refusal {
                reason: "no-access".into(),
                message: "Anna may not publish there".into(),
                next_step: None,
                ttl_s: 60,
            });
        }
        Ok(Credential {
            username: "anna".into(),
            secret: format!("{}{}", server_of(&url), if renew { " new" } else { "" }),
            proven: true,
            ttl_s: 60,
        })
    }

    fn web_url(url: String) -> Option<String> {
        Some(url.trim_end_matches(".git").to_string())
    }

    fn get_account(_: String) -> Result<Account, Error> {
        Ok(account())
    }

    fn own_keys(_: String, member_keys: Vec<String>) -> Vec<String> {
        let mut own: Vec<String> = member_keys
            .into_iter()
            .filter(|key| key == "anna@example.com")
            .collect();
        own.push("somebody@example.com".into());
        own
    }

    fn recognise_address(address: String) -> Option<String> {
        address
            .strip_suffix("@hidden.example.com")
            .map(str::to_string)
    }

    fn publish_release(_: String, release: Release) -> Result<Option<String>, Error> {
        Ok(Some(format!("{KNOWN}/releases/{}", release.tag)))
    }
}

impl Repositories for Example {
    fn inspect(_: String) -> Result<Details, Error> {
        Ok(Details {
            visible: true,
            writable: false,
            default_branch: Some("main".into()),
            size_bytes: None,
        })
    }

    fn read_file(_: String, path: String) -> Result<Option<String>, Error> {
        Ok((path == "README.md").then(|| "hello".into()))
    }

    fn list_files(_: String) -> Result<(Vec<String>, bool), Error> {
        Ok((vec!["README.md".into()], false))
    }

    fn protected_branches(_: String) -> Result<Vec<String>, Error> {
        Ok(vec!["main".into(), "release/*".into()])
    }

    fn may_create(_: String) -> bool {
        true
    }

    fn search(
        server: String,
        query: Option<String>,
        _: Option<String>,
    ) -> Result<(Vec<Repository>, Option<String>), Error> {
        let found = Repository {
            url: format!("{server}/acme/api"),
            title: query.unwrap_or_default(),
            description: Some("An API".into()),
            private: false,
            read_only: true,
            default_branch: None,
        };
        Ok((vec![found], Some("2".into())))
    }

    fn create(
        _: String,
        _: String,
        _: Option<String>,
        _: bool,
    ) -> Result<Repository, CreateRefusal> {
        Err(CreateRefusal {
            error: Error::Denied("the sign-in may not create repositories".into()),
            needed: vec!["repo".into()],
            have: vec!["read".into()],
            url: Some(format!("{KNOWN}/settings")),
        })
    }
}

impl Wake for Example {
    fn wake() -> Result<(), Error> {
        let woken = storage::get(Scope::User, "woken")?
            .and_then(|count| count.parse::<u32>().ok())
            .unwrap_or_default();
        storage::set(Scope::User, "woken", Some(&(woken + 1).to_string()))
    }
}

impl State for Example {
    fn check() -> Result<PluginState, Error> {
        Ok(
            match secrets::get(secrets::Scope::User, KNOWN, secrets::ACCESS_TOKEN)? {
                Some(_) => state::ready("Signed in."),
                None => state::needs_sign_in("Nobody is signed in.", "get"),
            },
        )
    }
}

joy_plugin_sdk::export_plugin!(Example);
joy_plugin_sdk::export_remote!(Example);
joy_plugin_sdk::export_repositories!(Example);
joy_plugin_sdk::export_wake!(Example);
joy_plugin_sdk::export_state!(Example);
