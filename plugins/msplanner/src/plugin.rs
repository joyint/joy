// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Joins the plugin to joy: [`Joy`] is the host behind the plugin's own
//! traits, [`Planner`] what joy calls.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use joy_plugin_sdk::nodes::{to_json, Node};
use joy_plugin_sdk::plugin::*;
use joy_plugin_sdk::state::{self, PluginState, State, Word};
use joy_plugin_sdk::wake::Wake;
use joy_plugin_sdk::{
    config, context, http, project, secrets, settings, storage, texts, ui, Error as JoyError,
};

use crate::auth::{CLIENT_ID, GRAPH_ADDRESS, LOGIN_ADDRESS};
use crate::commands::{Call, Standing, ALL_RIGHTS, COMMANDS, INTERVAL, INTERVAL_DEFAULT, PLAN};
use crate::host::{self, Error, Line, Redirect, Request, Response, Scope};

struct Planner;

const CALL: Call = Call { host: &Joy };

impl Plugin for Planner {
    fn describe() -> Manifest {
        Manifest {
            id: "msplanner".into(),
            display: "MS Planner".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            summary: texts!().summary(),
            rights: Rights {
                hosts: vec![
                    Host::Name(GRAPH_ADDRESS.into()),
                    Host::Name(LOGIN_ADDRESS.into()),
                ],
                items: ItemRights::READ | ItemRights::CREATE | ItemRights::CHANGE,
                ..no_rights()
            },
        }
    }

    fn commands() -> Vec<Command> {
        COMMANDS
            .iter()
            .map(|name| {
                let args = match *name {
                    "login" => vec![arg(ALL_RIGHTS).bool()],
                    _ => vec![],
                };
                command(texts!(), name, args)
            })
            .collect()
    }

    fn settings() -> Vec<Field> {
        settings![
            global(CLIENT_ID),
            project(PLAN).required(),
            project(INTERVAL)
                .number()
                .personal()
                .default(&INTERVAL_DEFAULT.to_string()),
        ]
    }

    fn choices(key: String, query: Option<String>) -> Result<Vec<(String, String)>, JoyError> {
        CALL.choices(&key, query.as_deref()).map_err(to_joy)
    }

    fn check(key: String, value: String) -> Result<(), JoyError> {
        CALL.check(&key, &value).map_err(to_joy)
    }

    fn run(command: String, args: Vec<(String, String)>) -> Result<String, JoyError> {
        CALL.run(&command, &args)
            .map(|lines| nodes(&lines))
            .map_err(to_joy)
    }
}

impl Wake for Planner {
    fn wake() -> Result<(), JoyError> {
        CALL.wake().map_err(to_joy)
    }
}

impl State for Planner {
    fn check() -> Result<PluginState, JoyError> {
        CALL.standing().map(state_of).map_err(to_joy)
    }
}

fn state_of(standing: Standing) -> PluginState {
    match standing {
        Standing::Ready(sentence) => state::ready(&sentence),
        Standing::NeedsSetup(sentence) => PluginState {
            word: Word::NeedsSetup,
            ..state::unknown(&sentence)
        },
        Standing::NeedsSignIn(sentence) => state::needs_sign_in(&sentence, "login"),
        Standing::Pending {
            sentence,
            lines,
            then_sign_in,
        } => PluginState {
            command: then_sign_in.then(|| "login".into()),
            ..state::with_nodes(state::pending(&sentence), &node(&lines))
        },
        Standing::Unknown(sentence) => state::unknown(&sentence),
    }
}

joy_plugin_sdk::export_plugin!(Planner);
joy_plugin_sdk::export_state!(Planner);
joy_plugin_sdk::export_wake!(Planner);

fn nodes(lines: &[Line]) -> String {
    to_json(&node(lines))
}

fn node(lines: &[Line]) -> Node {
    let mut nodes: Vec<Node> = lines
        .iter()
        .map(|line| match line {
            Line::Text(text) => Node::text(text.clone()),
            Line::Value { label, value } => Node::value(label, value.clone()),
            Line::Copy { label, text } => Node::copy(text).with_label(label),
        })
        .collect();
    match nodes.len() {
        1 => nodes.remove(0),
        _ => Node::Group {
            label: None,
            children: nodes,
            view: None,
        },
    }
}

fn to_joy(error: Error) -> JoyError {
    match error {
        Error::Denied(text) => JoyError::Denied(text),
        Error::NeedsSignIn(text) => JoyError::NeedsSignIn(text),
        Error::Unreachable(text) => JoyError::Unreachable(text),
        Error::NotFound(text) => JoyError::NotFound(text),
        Error::Conflict(text) => JoyError::Conflict(text),
        Error::Unavailable(text) => JoyError::Unavailable(text),
        Error::Invalid(text) => JoyError::Invalid(text),
        Error::Failed(text) => JoyError::Failed(text),
    }
}

fn of_joy(error: JoyError) -> Error {
    match error {
        JoyError::Denied(text) => Error::Denied(text),
        JoyError::NeedsSignIn(text) => Error::NeedsSignIn(text),
        JoyError::Unreachable(text) | JoyError::TooManyRequests(text) => Error::Unreachable(text),
        JoyError::NotFound(text) => Error::NotFound(text),
        JoyError::Conflict(text) => Error::Conflict(text),
        JoyError::Unavailable(text) => Error::Unavailable(text),
        JoyError::Invalid(text) => Error::Invalid(text),
        JoyError::Failed(text) => Error::Failed(text),
    }
}

/// joy itself, through its interfaces.
struct Joy;

impl host::Project for Joy {
    fn state_id(&self) -> String {
        project::state_id()
    }

    fn items(&self) -> Result<Vec<host::Item>, Error> {
        let items = project::items().map_err(of_joy)?;
        Ok(items.into_iter().map(item).collect())
    }

    fn encrypted_items(&self) -> Result<Vec<String>, Error> {
        project::encrypted_items().map_err(of_joy)
    }

    fn milestones(&self) -> Result<Vec<host::Milestone>, Error> {
        let milestones = project::milestones().map_err(of_joy)?;
        Ok(milestones
            .into_iter()
            .map(|milestone| host::Milestone {
                id: milestone.id,
                title: milestone.title,
            })
            .collect())
    }

    fn members(&self) -> Result<Vec<host::Member>, Error> {
        let members = project::members().map_err(of_joy)?;
        Ok(members
            .into_iter()
            .map(|member| host::Member {
                id: member.id,
                email: member.email,
            })
            .collect())
    }

    fn create_item(
        &self,
        fields: &host::Patch,
        changed_by: Option<&str>,
    ) -> Result<host::Item, Error> {
        project::create_item(&patch(fields), changed_by)
            .map(item)
            .map_err(of_joy)
    }

    fn update_item(
        &self,
        id: &str,
        fields: &host::Patch,
        base: &host::Patch,
        changed_by: Option<&str>,
    ) -> Result<host::Written, Error> {
        let base = patch(base);
        let written = project::update_item(id, &patch(fields), Some(&base), None, changed_by)
            .map_err(of_joy)?;
        Ok(host::Written {
            item: item(written.item),
            changed: written.changed,
            denied: written.denied,
        })
    }
}

fn item(item: project::Item) -> host::Item {
    host::Item {
        id: item.id,
        kind: item.kind,
        title: item.title,
        description: item.description,
        status: item.status,
        priority: item.priority,
        milestone: item.milestone,
        assignees: item.assignees,
        deps: item.deps,
    }
}

fn patch(fields: &host::Patch) -> project::Patch {
    let fields = fields.clone();
    project::Patch {
        kind: fields.kind,
        title: fields.title,
        description: fields.description,
        status: fields.status,
        priority: fields.priority,
        parent: None,
        milestone: fields.milestone,
        assignees: fields.assignees,
        deps: None,
        tags: None,
        effort: None,
        version: None,
        start: None,
        until: None,
        validity: None,
    }
}

impl host::Network for Joy {
    fn send(&self, request: &Request) -> Result<Response, Error> {
        let mut asked = http::request(request.method, request.url.as_str()).without_redirects();
        for (name, value) in &request.headers {
            if *name != "Content-Type" {
                asked = asked.header(name, value.as_str());
            }
        }
        if let Some((_, kind)) = request.headers.iter().find(|(n, _)| *n == "Content-Type") {
            asked = asked.body(kind, request.body.clone());
        }
        let answer = asked.send().map_err(of_joy)?;
        let headers = ["Retry-After"]
            .into_iter()
            .filter_map(|name| Some((name.to_string(), answer.header(name)?.to_string())))
            .collect();
        Ok(Response {
            status: answer.status,
            headers,
            body: answer.body,
        })
    }
}

fn place(scope: Scope) -> storage::Scope {
    match scope {
        Scope::Shared => storage::Scope::ProjectShared,
        Scope::Local => storage::Scope::ProjectLocal,
    }
}

impl host::Storage for Joy {
    fn data_keys(&self, scope: Scope) -> Result<Vec<String>, Error> {
        storage::keys(place(scope)).map_err(of_joy)
    }

    fn data(&self, scope: Scope, key: &str) -> Result<Option<String>, Error> {
        storage::get(place(scope), key).map_err(of_joy)
    }

    fn set_data(&self, scope: Scope, key: &str, value: Option<&str>) -> Result<(), Error> {
        storage::set(place(scope), key, value).map_err(of_joy)
    }

    fn lock(&self, key: &str, wait: Duration) -> bool {
        let wait = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
        storage::lock(storage::Scope::ProjectLocal, key, wait)
    }

    fn unlock(&self, key: &str) {
        storage::unlock(storage::Scope::ProjectLocal, key);
    }
}

impl host::Secrets for Joy {
    fn secret(&self, address: &str, key: &str) -> Result<Option<String>, Error> {
        secrets::get(secrets::Scope::UserInProject, address, key).map_err(of_joy)
    }

    fn set_secret(&self, address: &str, key: &str, value: Option<&str>) -> Result<(), Error> {
        secrets::set(secrets::Scope::UserInProject, address, key, value).map_err(of_joy)
    }
}

impl host::Settings for Joy {
    fn setting(&self, key: &str) -> Option<String> {
        config::get(key)
    }
}

impl host::Screen for Joy {
    fn attended(&self) -> bool {
        matches!(context::current().presence, context::Presence::Person)
    }

    fn show(&self, lines: &[Line]) {
        ui::show(&nodes(lines));
    }

    fn cancelled(&self) -> bool {
        ui::cancelled()
    }
}

impl host::Browser for Joy {
    fn redirect(&self) -> Option<Redirect> {
        ui::open_redirect().map(|redirect| Redirect {
            address: redirect.address,
            state: redirect.state,
        })
    }

    fn open(&self, url: &str) -> bool {
        ui::open_url(url)
    }

    fn came_back(&self, state: &str, wait: Duration) -> Option<String> {
        let wait = u32::try_from(wait.as_secs()).unwrap_or(u32::MAX);
        ui::await_redirect(state, wait)
    }

    fn unguessable(&self) -> Vec<u8> {
        wasip2::random::random::get_random_bytes(32)
    }
}

impl host::Time for Joy {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|since| u64::try_from(since.as_millis()).ok())
            .unwrap_or_default()
    }

    fn sleep(&self, how_long: Duration) {
        std::thread::sleep(how_long);
    }

    fn random(&self) -> u64 {
        RandomState::new().build_hasher().finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_texts_are_complete_in_every_language() {
        for texts in [
            include_str!("../texts.json"),
            include_str!("../texts.de.json"),
        ] {
            assert_eq!(texts::differences::<Planner>(texts, &[]), [""; 0]);
        }
    }

    #[test]
    fn the_readmes_list_the_settings_with_their_kind() {
        let readmes = [
            (include_str!("../README.md"), false),
            (include_str!("../README.de.md"), true),
        ];
        for (readme, german) in readmes {
            assert_eq!(texts::table_differences::<Planner>(readme, german), [""; 0]);
            assert_eq!(
                texts::operators_chapter_differences(readme, german),
                [""; 0]
            );
        }
    }

    #[test]
    fn a_state_says_which_command_helps_and_carries_the_text_to_copy() {
        let state = state_of(Standing::NeedsSignIn("Nobody.".into()));
        assert_eq!(
            (state.word, state.command.as_deref()),
            (Word::NeedsSignIn, Some("login"))
        );
        let copy = Line::Copy {
            label: "For the IT",
            text: "one\ntwo".into(),
        };
        let state = state_of(Standing::Pending {
            sentence: "Wait.".into(),
            lines: vec![Line::Text("Forward it.".into()), copy],
            then_sign_in: false,
        });
        assert_eq!((state.word, state.command), (Word::Pending, None));
        let nodes: Node = serde_json::from_str(&state.nodes.unwrap()).unwrap();
        let Node::Group { children, .. } = nodes else {
            panic!("a group");
        };
        assert_eq!(children[1], Node::copy("one\ntwo").with_label("For the IT"));
        let state = state_of(Standing::NeedsSetup("No ID.".into()));
        assert_eq!((state.word, state.command), (Word::NeedsSetup, None));
    }
}
