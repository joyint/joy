// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `joy <plugin> <command>` and `joy <plugin> config`. The commands, arguments
//! and settings are the plugin's own; joy reads the command line, draws the
//! answer and keeps the settings.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use clap::builder::{PossibleValuesParser, Resettable};
use clap::{Arg, ArgAction, ArgMatches, Command};
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use joy_core::guard::Action;
use joy_core::host::{process_host, HostKind};
use joy_core::plugins::Error;
use joy_core::vcs::contact::host_of;
use joy_plugins::local::{change_setting, is_shared, Chosen, Files, Keychain, Machine, ValueFor};
use joy_plugins::rights::writes_items;
use joy_plugins::services::Config;
use joy_plugins::{Argument, Command as PluginCommand, Field, FieldScope, Hosting, Plugin};
use serde::Serialize;

use crate::contact_report::{remote_of_checkout, sign_in_line};
use crate::plugins::{acts_for_an_ai, asking, machine, plain, root};
use crate::{color, output, JOY};

const CONFIG: &str = "config";
/// The value that takes a setting back, as in `joy config set`.
const NONE: &str = "none";
/// The long options joy itself has on every command.
const TAKEN: &[&str] = &[
    "help",
    "json",
    "passphrase",
    "passphrase-stdin",
    "session",
    "user",
    "working-dir",
];

/// A call of a plugin as it was typed.
pub struct Call {
    id: String,
    matches: ArgMatches,
}

/// The command of the plugin `id`. An id nobody has ends the run like any
/// other unknown command.
pub fn read(
    args: &[String],
    joy: Command,
    id: &str,
    dir: Option<&Path>,
) -> Result<(ArgMatches, Call)> {
    let start = dir.map(Path::to_path_buf).or_else(|| working_dir(args));
    let root = match start {
        Some(dir) => joy_core::store::find_project_root(&dir),
        None => root(),
    };
    let joy = with_known_commands_only(joy);
    let chosen = match machine(root.as_deref())?.first(id) {
        Ok(chosen) => chosen,
        Err(Error::NotFound(_)) => {
            joy.get_matches_from(args);
            bail!("{id} is no command")
        }
        Err(error) => {
            if args.iter().any(|arg| arg == "--json") {
                output::set_mode(output::OutputMode::Json);
            }
            let error = error.into();
            return Err(refuse(Refused::of(id, None, &error), error));
        }
    };
    let matches = joy
        .subcommand(command_of(id, &chosen.plugin)?)
        .get_matches_from(args);
    let call = Call {
        id: id.to_string(),
        matches: matches.subcommand_matches(id).cloned().unwrap_or_default(),
    };
    Ok((matches, call))
}

fn with_known_commands_only(joy: Command) -> Command {
    joy.allow_external_subcommands(false)
        .external_subcommand_value_parser(Resettable::Reset)
}

/// `-w` where it follows the plugin's id.
fn working_dir(args: &[String]) -> Option<PathBuf> {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if matches!(arg.as_str(), "-w" | "--working-dir") {
            return args.next().map(PathBuf::from);
        }
        let attached = arg
            .strip_prefix("--working-dir=")
            .or_else(|| arg.strip_prefix("-w").filter(|_| !arg.starts_with("--")));
        if let Some(dir) = attached {
            return Some(PathBuf::from(dir));
        }
    }
    None
}

/// The commands of the plugins on this machine, for the shell's completion.
pub fn with_plugins(mut joy: Command) -> Command {
    let root = root();
    let Ok(machine) = machine(root.as_deref()) else {
        return joy;
    };
    for id in machine.library().ids() {
        let command = machine
            .first(&id)
            .ok()
            .and_then(|chosen| command_of(&id, &chosen.plugin).ok());
        if let Some(command) = command {
            joy = joy.subcommand(command);
        }
    }
    joy
}

fn command_of(id: &str, plugin: &Plugin) -> Result<Command> {
    let manifest = plugin.manifest();
    let summary = plain(&manifest.summary);
    let mut command = Command::new(id.to_string())
        .about(summary.clone())
        .long_about(format!(
            "{} {}\n\n{}",
            plain(&manifest.display),
            plain(&manifest.version),
            summary
        ))
        .subcommand_required(true)
        .arg_required_else_help(true);
    for own in own_commands(plugin)? {
        let mut sub = Command::new(own.name.clone()).about(plain(&own.summary));
        for field in own
            .args
            .iter()
            .filter(|field| !(field.secret && field.required))
        {
            sub = sub.arg(argument(id, field));
        }
        command = command.subcommand(sub);
    }
    Ok(command.subcommand(config_command(id, &plugin.settings()?)))
}

fn own_commands(plugin: &Plugin) -> Result<Vec<PluginCommand>, Error> {
    let mut commands = plugin.commands()?;
    commands.retain(|command| command.name != CONFIG && command.name != "help");
    Ok(commands)
}

/// A required argument stands at its place, an optional one behind `--<key>`.
/// A secret is never typed on the command line: its option only makes joy ask.
fn argument(id: &str, field: &Argument) -> Arg {
    let mut help = plain(&field.label);
    if let Some(default) = &field.default_value {
        help.push_str(&format!(" [default: {}]", plain(default)));
    }
    let arg = Arg::new(arg_id(field)).help(help);
    let named = |arg: Arg| match TAKEN.contains(&field.key.as_str()) {
        true => arg.long(format!("{id}-{}", field.key)),
        false => arg.long(field.key.clone()),
    };
    if field.secret || (field.kind == "bool" && !field.required) {
        return named(arg).action(ArgAction::SetTrue);
    }
    let arg = match field.required {
        true => arg.required(true),
        false => named(arg),
    };
    let arg = arg.value_name(field.key.to_uppercase());
    match field.kind.as_str() {
        "bool" => arg.value_parser(PossibleValuesParser::new(["true", "false"])),
        "number" => arg
            .allow_negative_numbers(true)
            .value_parser(|text: &str| number(text).map(str::to_string)),
        "choice" => arg.add(ArgValueCompleter::new(choices_of(id, &field.key))),
        _ => arg,
    }
}

fn arg_id(field: &Argument) -> String {
    format!("plugin:{}", field.key)
}

fn number(text: &str) -> Result<&str, String> {
    match text.trim().parse::<f64>() {
        Ok(number) if number.is_finite() => Ok(text.trim()),
        _ => Err("expected a number".to_string()),
    }
}

/// The values a plugin offers, where the person has allowed it already.
fn choices_of(
    id: &str,
    key: &str,
) -> impl Fn(&OsStr) -> Vec<CompletionCandidate> + Send + Sync + Clone + 'static {
    let (id, key) = (id.to_string(), key.to_string());
    move |typed: &OsStr| {
        let typed = typed.to_string_lossy();
        let root = root();
        let found = machine(root.as_deref()).ok().and_then(|machine| {
            let chosen = machine.first(&id).ok()?;
            let scope = machine.allowed(&chosen.plugin, &asking(root.as_deref()))?;
            chosen.plugin.choices(&scope, &key, Some(&*typed)).ok()
        });
        found
            .unwrap_or_default()
            .into_iter()
            .filter(|(value, _)| value.starts_with(&*typed))
            .map(|(value, label)| CompletionCandidate::new(value).help(Some(plain(&label).into())))
            .collect()
    }
}

fn config_command(id: &str, fields: &[Field]) -> Command {
    let key = |help: &'static str| {
        let keys: Vec<String> = fields.iter().map(|field| field.key.clone()).collect();
        Arg::new("key")
            .required(true)
            .value_name("KEY")
            .help(help)
            .value_parser(PossibleValuesParser::new(keys))
    };
    let of_server = fields.iter().any(|field| field.per_server);
    let server = |command: Command| match of_server {
        true => command.arg(
            Arg::new("server")
                .long("server")
                .value_name("ADDRESS")
                .help("The server the setting belongs to"),
        ),
        false => command,
    };
    let of_plugin = id.to_string();
    let value = Arg::new("value")
        .value_name("VALUE")
        .allow_negative_numbers(true)
        .help("The value; `none` takes it back. Left out for a secret, joy asks for it")
        .add(ArgValueCompleter::new(move |typed: &OsStr| {
            // The key is the word before the one being completed.
            let words: Vec<String> = std::env::args().collect();
            let key = words.iter().rposition(|word| word == "set");
            match key.and_then(|at| words.get(at + 1)) {
                Some(key) => choices_of(&of_plugin, key)(typed),
                None => Vec::new(),
            }
        }));
    let config = Command::new(CONFIG).about("Show or modify the plugin's settings");
    if fields.is_empty() {
        return config;
    }
    config
        .subcommand(server(
            Command::new("get")
                .about("Get a setting")
                .arg(key("Setting")),
        ))
        .subcommand(server(
            Command::new("set")
                .about("Set a setting")
                .arg(key("Setting"))
                .arg(value),
        ))
}

pub fn run(call: Call) -> Result<()> {
    let root = root();
    let root = root.as_deref();
    let machine = machine(root)?;
    match call.matches.subcommand() {
        Some((CONFIG, matches)) => config(&machine, root, &call.id, matches),
        Some((name, matches)) => run_command(&machine, root, &call.id, name, matches)
            .map_err(|error| refuse(Refused::of(&call.id, server_named(matches), &error), error)),
        None => bail!("{} needs a command", call.id),
    }
}

/// A command of a plugin that failed, as `--json` tells it.
#[derive(Debug, Serialize, PartialEq)]
struct Refused {
    /// The server it was about, empty where there is none.
    host: String,
    state: &'static str,
    message: String,
    /// The one next step, empty where the message names it or there is none.
    action: String,
}

impl Refused {
    fn of(id: &str, server: Option<&str>, error: &anyhow::Error) -> Refused {
        let state = match error.downcast_ref::<Error>() {
            Some(Error::NotAllowed(_)) => "plugin_not_allowed",
            Some(Error::Denied(_)) => "denied",
            Some(Error::NeedsSignIn(_)) => "needs_sign_in",
            Some(Error::Unreachable(_)) => "offline",
            Some(Error::TooManyRequests(_)) => "rate_limited",
            Some(Error::Unavailable(_)) => "unsupported",
            _ => "error",
        };
        let message = format!("{error:#}");
        let remote = match server {
            Some(server) => server.to_string(),
            None => root().map_or_else(String::new, |root| remote_of_checkout(&root)),
        };
        let says_it = message.contains("`joy ");
        let action = match state {
            "plugin_not_allowed" => format!("run `{JOY} plugins enable {id}`"),
            "needs_sign_in" if acts_for_an_ai() => format!(
                "sign in on the machine that owns the session, or store a token there with \
                 `{JOY} {id} login --token-stdin`"
            ),
            "needs_sign_in" if !says_it => sign_in_line(&remote, &asking(root().as_deref())),
            _ if error.is::<NothingPiped>() => {
                "pipe ONE line into joy, or run it on a terminal to be asked for it".to_string()
            }
            _ => String::new(),
        };
        Refused {
            host: host_of(&remote),
            state,
            message,
            action,
        }
    }

    fn lines(&self) -> String {
        let mut text = format!("{}\n  = note: state {}", self.message, self.state);
        if !self.action.is_empty() {
            text.push_str(&format!("\n  = help: {}", self.action));
        }
        text
    }
}

/// A secret was to come from stdin, and nothing came.
#[derive(Debug)]
struct NothingPiped(String);

impl std::fmt::Display for NothingPiped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is empty", self.0)
    }
}

impl std::error::Error for NothingPiped {}

/// With `--json` the refusal is the command's answer and ends the run. At a
/// terminal the state and the next step follow the sentence, where there is
/// more to say than that it failed.
fn refuse(refused: Refused, error: anyhow::Error) -> anyhow::Error {
    if !output::is_json() {
        return match refused.state == "error" && refused.action.is_empty() {
            true => error,
            false => anyhow::anyhow!(refused.lines()),
        };
    }
    if output::emit(refused).is_err() {
        return error;
    }
    crate::say_what_waits();
    std::process::exit(1);
}

fn server_named(matches: &ArgMatches) -> Option<&str> {
    let server = matches.try_get_one::<String>("plugin:server").ok()??;
    Some(server.as_str())
}

fn run_command(
    machine: &Machine,
    root: Option<&Path>,
    id: &str,
    name: &str,
    matches: &ArgMatches,
) -> Result<()> {
    let chosen = machine.allowed_one(id, process_host())?;
    let plugin = &chosen.plugin;
    let Some(command) = own_commands(plugin)?
        .into_iter()
        .find(|one| one.name == name)
    else {
        bail!("{id} has no command {name}");
    };
    let mut args = Vec::new();
    for field in &command.args {
        if let Some(value) = given(field, matches)? {
            args.push((field.key.clone(), value));
        }
    }
    let acts = !matches!(name, "login" | "logout");
    let scope = machine.call(&chosen, &asking(root), acts)?;
    let answer = plugin.run(&scope, name, &args);
    if let (true, Some(root)) = (acts && writes_items(&plugin.manifest().rights), root) {
        let person = scope.caller.member.as_deref().unwrap_or_default();
        joy_core::git_ops::auto_git_post_command(
            root,
            &format!("{id} {name}"),
            &format!("{id} delegated-by:{person}"),
        );
    }
    let answer = answer?;
    if output::is_json() {
        return output::emit(serde_json::from_str::<serde_json::Value>(&answer)?);
    }
    crate::nodes::print(&serde_json::from_str(&answer)?);
    Ok(())
}

/// The value of one argument; a secret is asked for now.
fn given(field: &Argument, matches: &ArgMatches) -> Result<Option<String>> {
    let name = arg_id(field);
    if field.secret {
        return match field.required || matches.get_flag(&name) {
            true => secret(&field.label).map(Some),
            false => Ok(None),
        };
    }
    if field.kind == "bool" && !field.required {
        return Ok(matches.get_flag(&name).then(|| "true".to_string()));
    }
    Ok(matches.get_one::<String>(&name).cloned())
}

/// A secret: asked for at a terminal, else one line of stdin.
fn secret(label: &str) -> Result<String> {
    use std::io::IsTerminal;
    let value = match std::io::stdin().is_terminal() {
        true if process_host() == HostKind::Interactive => {
            super::auth::hidden_line(&format!("{}: ", plain(label)))?
        }
        true => bail!(
            "{} is asked for at a terminal or read from stdin",
            plain(label)
        ),
        false => {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            let line = line.trim_end_matches(['\r', '\n']).to_string();
            if line.is_empty() {
                return Err(NothingPiped(plain(label)).into());
            }
            line
        }
    };
    match value.is_empty() {
        true => bail!("{} is empty", plain(label)),
        false => Ok(value),
    }
}

#[derive(Serialize)]
struct Setting {
    key: String,
    label: String,
    /// Where the value lives: `global` or `project`, with `own value` and
    /// `per server` where they apply.
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    server: Option<String>,
    /// The value in force; of a secret nothing is shown.
    value: Option<String>,
    /// Whether the value is the plugin's own default.
    default: bool,
    /// Whether the value comes with the plugin and the person set none.
    built_in: bool,
    personal: bool,
}

fn config(machine: &Machine, root: Option<&Path>, id: &str, matches: &ArgMatches) -> Result<()> {
    let chosen = machine.first(id)?;
    let fields = chosen.plugin.settings()?;
    let Some((task, matches)) = matches.subcommand() else {
        return show(id, settings_of(&chosen, root, &fields)?);
    };
    let key = matches.get_one::<String>("key").map_or("", String::as_str);
    let server = matches
        .try_get_one::<String>("server")
        .ok()
        .flatten()
        .map(|address| address.trim().trim_end_matches('/').to_string());
    let Some(field) = fields.iter().find(|field| field.key == key) else {
        bail!("{id} has no setting {key}");
    };
    if field.per_server != server.is_some() {
        match server {
            Some(_) => bail!("{key} belongs to no server, leave out --server"),
            None => bail!("{key} belongs to a server: name it with --server <ADDRESS>"),
        }
    }
    if task == "get" {
        let found = settings_of(&chosen, root, std::slice::from_ref(field))?
            .into_iter()
            .find(|one| one.server == server);
        if output::is_json() {
            return output::emit(found);
        }
        match found.and_then(|one| one.value) {
            Some(value) => println!("{value}"),
            None => std::process::exit(1),
        }
        return Ok(());
    }
    let value = match matches.get_one::<String>("value") {
        Some(value) if value == NONE => None,
        Some(_) if field.secret => {
            bail!("{key} is a secret: leave the value out, {JOY} asks for it")
        }
        Some(value) => Some(typed(&field.key, &field.kind, value)?),
        None if field.secret => Some(secret(&field.label)?),
        None => bail!("{key} needs a value"),
    };
    set(machine, root, &chosen, field, server.as_deref(), value)
}

fn typed(key: &str, kind: &str, value: &str) -> Result<String> {
    match kind {
        "number" => number(value)
            .map(str::to_string)
            .map_err(|e| anyhow::anyhow!("'{value}' is not valid for '{key}': {e}")),
        "bool" if !matches!(value, "true" | "false") => {
            bail!("'{value}' is not valid for '{key}': expected true or false")
        }
        _ => Ok(value.to_string()),
    }
}

fn set(
    machine: &Machine,
    root: Option<&Path>,
    chosen: &Chosen,
    field: &Field,
    server: Option<&str>,
    value: Option<String>,
) -> Result<()> {
    let id = &chosen.plugin.manifest().id;
    let key = &field.key;
    if let Some(value) = &value {
        let chosen = machine.allowed_one(id, process_host())?;
        let scope = machine.call(&chosen, &asking(root), false)?;
        chosen.plugin.check(&scope, key, value)?;
    }
    let value = value.as_deref();
    if field.scope == FieldScope::Global && process_host() == HostKind::Delegated {
        bail!("only a person sets a global setting");
    }
    if field.secret {
        let Some(server) = server else {
            bail!("{key} is a secret without a server, which only {id} itself stores");
        };
        let address = match server.contains("://") {
            true => server.to_string(),
            false => format!("https://{server}"),
        };
        Keychain::new(id, &chosen.found.holder(), root)?.set_for_server(&address, key, value)?;
    } else {
        let whom = match field.personal || field.scope == FieldScope::Global {
            true => ValueFor::Me,
            false => ValueFor::Everybody,
        };
        let shared = is_shared(field, whom);
        if shared {
            let Some(root) = root else {
                bail!("{key} is set for a project, and no project is open here");
            };
            crate::auth_gate::enforce_at(root, &Action::ManageProject, "project")?;
        }
        change_setting(&chosen.plugin, root, key, server, whom, value)?;
        if let (true, Some(root)) = (shared, root) {
            let person = joy_core::identity::resolve_identity(root)?;
            joy_core::git_ops::auto_git_post_command(
                root,
                &format!("{id} config set {key}"),
                &person.log_user(),
            );
        }
    }
    let shown = match (value, field.secret) {
        (None, _) => NONE,
        (Some(_), true) => "stored",
        (Some(value), false) => value,
    };
    if output::is_json() {
        return output::emit(serde_json::json!({ "key": key, "value": shown }));
    }
    println!("{key} = {}", plain(shown));
    Ok(())
}

fn settings_of(chosen: &Chosen, root: Option<&Path>, fields: &[Field]) -> Result<Vec<Setting>> {
    let files = Files::of(&chosen.plugin, root)?;
    let own = Files::of(&chosen.plugin, root)?.without_built_in();
    let (servers, own_servers) = (files.servers(), own.servers());
    let mut settings = Vec::new();
    for field in fields {
        let setting = |server: Option<String>, set: Option<String>| {
            let shipped = field.built_in_value(server.as_deref());
            let built_in = set.is_none() && shipped.is_some();
            Setting {
                key: field.key.clone(),
                label: field.label.clone(),
                kind: kind_in_words(field),
                server,
                default: set.is_none() && !built_in,
                built_in,
                value: match field.secret {
                    true => None,
                    false => set
                        .or_else(|| shipped.map(str::to_string))
                        .or_else(|| field.default_value.clone()),
                },
                personal: field.personal,
            }
        };
        match field.per_server {
            true => settings.extend(servers.iter().map(|server| {
                let set = own_servers
                    .iter()
                    .find(|one| one.address == server.address)
                    .and_then(|one| one.values.iter().find(|(key, _)| *key == field.key));
                setting(
                    Some(server.address.clone()),
                    set.map(|(_, value)| value.clone()),
                )
            })),
            false => settings.push(setting(None, own.get(&field.key))),
        }
    }
    Ok(settings)
}

fn kind_in_words(field: &Field) -> String {
    let mut words = vec![match field.scope {
        FieldScope::Global => "global",
        FieldScope::Project => "project",
    }];
    if field.personal {
        words.push("own value");
    }
    if field.per_server {
        words.push("per server");
    }
    words.join(", ")
}

fn show(id: &str, settings: Vec<Setting>) -> Result<()> {
    if output::is_json() {
        return output::emit(settings);
    }
    println!("{}", color::header(&format!("Settings of {id}")));
    for setting in &settings {
        let name = match &setting.server {
            Some(server) => format!("{} ({})", setting.key, plain(server)),
            None => setting.key.clone(),
        };
        let value = match &setting.value {
            Some(value) => plain(value),
            None => color::inactive("not set"),
        };
        let note = match (setting.built_in, setting.default && setting.value.is_some()) {
            (true, _) => format!(" {}", color::inactive("[built in]")),
            (_, true) => format!(" {}", color::inactive("[default]")),
            _ => String::new(),
        };
        println!("{}{note}", color::key_value(&name, &value, 24));
        let about = format!("{} ({})", plain(&setting.label), setting.kind);
        println!("  {}", color::inactive(&about));
    }
    println!("{}", color::separator());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(key: &str, kind: &str, required: bool, secret: bool) -> Argument {
        Argument {
            key: key.into(),
            label: format!("The {key}"),
            kind: kind.into(),
            required,
            secret,
            default_value: None,
        }
    }

    fn parse(fields: &[Argument], args: &[&str]) -> Result<Vec<Option<String>>, clap::Error> {
        let mut command = Command::new("run");
        for field in fields {
            command = command.arg(argument("example", field));
        }
        let matches =
            command.try_get_matches_from(std::iter::once("run").chain(args.iter().copied()))?;
        Ok(fields
            .iter()
            .map(|field| given(field, &matches).unwrap())
            .collect())
    }

    #[test]
    fn a_setting_says_its_kind_in_words() {
        let mut field = Field {
            key: "plan".into(),
            label: "Plan".into(),
            kind: "text".into(),
            scope: FieldScope::Project,
            personal: false,
            per_server: false,
            required: false,
            secret: false,
            default_value: None,
            built_in: Vec::new(),
        };
        assert_eq!(kind_in_words(&field), "project");
        field.personal = true;
        assert_eq!(kind_in_words(&field), "project, own value");
        field.scope = FieldScope::Global;
        field.personal = false;
        field.per_server = true;
        assert_eq!(kind_in_words(&field), "global, per server");
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_string())
    }

    #[test]
    fn a_failed_command_has_a_state_word_and_the_next_step() {
        let piped = Refused::of("github", None, &NothingPiped("Token".into()).into());
        assert_eq!(
            piped.lines(),
            "Token is empty\n  = note: state error\n  = help: pipe ONE line into joy, or run \
             it on a terminal to be asked for it"
        );
        let of = |error: Error| {
            let refused = Refused::of("github", Some("git.example.com:8443"), &error.into());
            assert_eq!(refused.host, "git.example.com");
            (refused.state, refused.action)
        };
        let words = [
            (Error::Denied("x".into()), "denied"),
            (
                Error::NeedsSignIn("run `joy github login`".into()),
                "needs_sign_in",
            ),
            (Error::Unreachable("x".into()), "offline"),
            (Error::Unavailable("x".into()), "unsupported"),
            (Error::Invalid("x".into()), "error"),
        ];
        for (error, word) in words {
            assert_eq!(of(error), (word, String::new()));
        }
        assert_eq!(
            of(Error::refused("GitHub", "github")),
            (
                "plugin_not_allowed",
                format!("run `{JOY} plugins enable github`")
            )
        );
        let (_, action) = of(Error::NeedsSignIn(
            "GitHub did not accept this token".into(),
        ));
        assert!(!action.is_empty());
    }

    #[test]
    fn a_required_argument_has_its_place_and_an_optional_one_its_name() {
        let fields = [
            field("window", "text", true, false),
            field("server", "address", false, false),
            field("all", "bool", false, false),
            field("count", "number", false, false),
        ];
        assert_eq!(
            parse(
                &fields,
                &[
                    "2w",
                    "--server",
                    "git.example.com",
                    "--all",
                    "--count",
                    "-3"
                ]
            )
            .unwrap(),
            [
                some("2w"),
                some("git.example.com"),
                some("true"),
                some("-3")
            ]
        );
        assert_eq!(
            parse(&fields, &["2w"]).unwrap(),
            [some("2w"), None, None, None]
        );
        assert!(parse(&fields, &[]).is_err());
        assert!(parse(&fields, &["2w", "--count", "many"]).is_err());
    }

    #[test]
    fn a_choice_takes_a_value_that_is_not_offered() {
        let fields = [field("window", "choice", true, false)];
        assert_eq!(parse(&fields, &["5d"]).unwrap(), [some("5d")]);
    }

    #[test]
    fn a_name_nobody_has_is_an_unknown_command() {
        let joy = with_known_commands_only(<crate::Cli as clap::CommandFactory>::command());
        let error = joy.try_get_matches_from(["joy", "statsu"]).unwrap_err();
        assert_eq!(error.kind(), clap::error::ErrorKind::InvalidSubcommand);
        assert_eq!(error.exit_code(), 2);
        let said = error.to_string();
        assert!(said.contains("unrecognized subcommand 'statsu'"), "{said}");
        assert!(said.contains("'status'"), "{said}");
    }

    #[test]
    fn a_secret_is_not_taken_from_the_command_line() {
        let fields = [field("token", "text", false, true)];
        assert!(parse(&fields, &["--token", "abc"]).is_err());
        assert_eq!(parse(&fields, &[]).unwrap(), [None]);
    }

    #[test]
    fn a_name_of_joy_itself_stays_joys() {
        let fields = [field("user", "text", false, false)];
        assert_eq!(
            parse(&fields, &["--example-user", "anna"]).unwrap(),
            [some("anna")]
        );
    }

    #[test]
    fn a_working_directory_behind_the_plugin_is_seen() {
        let dir = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            working_dir(&args)
        };
        for args in [
            &["joy", "bi", "report", "-w", "/srv/api"][..],
            &["joy", "bi", "report", "-w/srv/api"],
            &["joy", "bi", "report", "--working-dir=/srv/api"],
        ] {
            assert_eq!(dir(args), Some(PathBuf::from("/srv/api")), "{args:?}");
        }
        assert_eq!(dir(&["joy", "bi", "report", "--window", "2w"]), None);
    }

    #[test]
    fn a_setting_takes_only_values_of_its_kind() {
        let number = field("interval", "number", false, false);
        assert_eq!(typed(&number.key, &number.kind, "15").unwrap(), "15");
        assert!(typed(&number.key, &number.kind, "often").is_err());
        let flag = field("active", "bool", false, false);
        assert!(typed(&flag.key, &flag.kind, "yes").is_err());
    }
}
