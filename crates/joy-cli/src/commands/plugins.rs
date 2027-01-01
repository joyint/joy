// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `joy plugins`: which plugins are here, and what a person does with them.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use joy_core::auth::issue::Operator;
use joy_core::auth::plugin as member;
use joy_core::guard::{Action, Guard};
use joy_core::host::process_host;
use joy_core::identity::Identity;
use joy_core::plugins::Error;
use joy_core::store;
use joy_plugins::built_in::is_built_in;
use joy_plugins::local::{Chosen, Found, Machine, Source, Standing};
use joy_plugins::registry::{Offer, Registry};
use joy_plugins::rights::{writes_items, Listed};
use joy_plugins::signature;
use serde::Serialize;

use crate::plugins::{
    acts_for_an_ai, machine, network, place, plain, rights_rows, root, short_path, unfit_line,
    vendor,
};
use crate::{color, output, JOY};

#[derive(clap::Args)]
pub struct PluginsArgs {
    #[command(subcommand)]
    command: PluginsCommand,
}

#[derive(clap::Subcommand)]
enum PluginsCommand {
    /// List the plugins with their place, vendor and rights
    Ls,
    /// Install a plugin on this machine
    Install(IdArgs),
    /// Remove a plugin from this machine; its settings stay
    Remove(IdArgs),
    /// Update the installed plugins, or only one
    Update(UpdateArgs),
    /// Allow a plugin, and add one that changes items to the project
    Enable(EnableArgs),
    /// Take a plugin out of the project, or its permission back
    Disable(IdArgs),
}

#[derive(clap::Args)]
struct IdArgs {
    /// Plugin ID (e.g. msplanner)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_plugin_id))]
    id: String,
}

#[derive(clap::Args)]
struct UpdateArgs {
    /// Plugin ID (e.g. msplanner); left out, all of them
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_plugin_id))]
    id: Option<String>,
}

#[derive(clap::Args)]
struct EnableArgs {
    /// Plugin ID (e.g. msplanner)
    #[arg(add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_plugin_id))]
    id: String,

    /// Allow it without a question; only for a member who may manage the project
    #[arg(long)]
    force: bool,
}

pub fn run(args: PluginsArgs) -> Result<()> {
    let root = root();
    let root = root.as_deref();
    let machine = machine(root)?;
    match args.command {
        PluginsCommand::Ls => ls(&machine, root),
        PluginsCommand::Install(args) => install(&machine, &args.id),
        PluginsCommand::Remove(args) => remove(&machine, &args.id),
        PluginsCommand::Update(args) => update(&machine, args.id.as_deref()),
        PluginsCommand::Enable(args) => enable(&machine, root, &args.id, args.force),
        PluginsCommand::Disable(args) => disable(&machine, root, &args.id),
    }
}

#[derive(Serialize)]
struct Row {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<PathBuf>,
    /// The maker whose signature is valid.
    vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rights: Option<Listed>,
    /// `allowed`, `refused` or `open`.
    #[serde(skip_serializing_if = "Option::is_none")]
    permission: Option<&'static str>,
    /// Whether it is a member of the open project, for one that changes items.
    #[serde(skip_serializing_if = "Option::is_none")]
    member: Option<bool>,
    /// Why it is not loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
    #[serde(skip)]
    place: String,
    #[serde(skip)]
    vendor_text: String,
}

fn row(machine: &Machine, members: Option<&[String]>, found: &Found) -> Result<Row> {
    let mut row = Row {
        id: found.id.clone(),
        name: None,
        version: None,
        source: match found.source {
            Source::BuiltIn => "built-in",
            Source::Project => "project",
            Source::Person => "person",
            Source::System => "system",
        },
        file: found.file.clone(),
        vendor: found.maker.clone(),
        rights: None,
        permission: None,
        member: None,
        problem: None,
        place: place(found),
        vendor_text: vendor(found),
    };
    let plugin = match (found.parts(), found.load()) {
        (Err(mismatch), _) => {
            row.problem = Some(unfit_line(&found.id, &mismatch));
            return Ok(row);
        }
        (_, Err(error)) => {
            row.problem = Some(format!("The plugin {} is not loaded: {error}", found.id));
            return Ok(row);
        }
        (Ok(_), Ok(plugin)) => plugin,
    };
    let manifest = plugin.manifest();
    row.name = Some(manifest.display.clone());
    row.version = Some(manifest.version.clone());
    row.rights = Some(Listed::from(&manifest.rights));
    row.permission = Some(
        match machine.permissions().standing(found, &manifest.rights)? {
            Standing::Allowed => "allowed",
            Standing::Refused => "refused",
            Standing::Open => "open",
        },
    );
    row.member = members
        .filter(|_| writes_items(&manifest.rights))
        .map(|members| members.contains(&found.id));
    Ok(row)
}

fn ls(machine: &Machine, root: Option<&Path>) -> Result<()> {
    let members = match root {
        Some(root) => Some(member::plugins(&store::load_project(root)?)),
        None => None,
    };
    let mut rows = Vec::new();
    for id in machine.library().ids() {
        let found = match machine.first(&id) {
            Ok(chosen) => Some(chosen.found),
            Err(_) => machine.library().find(&id).into_iter().next(),
        };
        if let Some(found) = found {
            rows.push(row(machine, members.as_deref(), &found)?);
        }
    }
    if output::is_json() {
        return output::emit(rows);
    }
    println!("{}", color::header("Plugins"));
    for row in &rows {
        print_row(row);
    }
    println!("{}", color::footer(&color::plural(rows.len(), "plugin")));
    Ok(())
}

fn print_row(row: &Row) {
    let title = match (&row.name, &row.version) {
        (Some(name), Some(version)) => format!("{} {}", plain(name), plain(version)),
        _ => String::new(),
    };
    println!("{}  {title}", color::id(&row.id));
    let line = |name: &str, text: &str| println!("  {}", color::key_value(name, text, 11));
    if let Some(problem) = &row.problem {
        line("State", &color::warning(problem));
    } else {
        let allowed = match row.permission {
            Some("allowed") => color::success("allowed"),
            Some("refused") => color::warning("not allowed"),
            _ => color::inactive("asks for a permission when it is first needed"),
        };
        let member = match row.member {
            Some(true) => ", member of this project",
            Some(false) => ", no member of this project",
            None => "",
        };
        line("State", &format!("{allowed}{member}"));
    }
    line("Place", &row.place);
    line("Vendor", &row.vendor_text);
    for (name, lines) in row.rights.iter().flat_map(rights_rows) {
        let lines: Vec<String> = lines.iter().map(|text| plain(text)).collect();
        line(name, &lines.join(", "));
    }
    println!();
}

/// What a change answers.
#[derive(Serialize)]
struct Changed<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'a str>,
    changed: bool,
}

fn say(id: &str, version: Option<&str>, changed: bool, text: &str) -> Result<()> {
    if output::is_json() {
        return output::emit(Changed {
            id,
            version,
            changed,
        });
    }
    println!("{text}");
    Ok(())
}

fn refuse_built_in(id: &str) -> Result<()> {
    if is_built_in(id) {
        bail!("{id} is built into joy. A new version comes with `{JOY} update`.");
    }
    Ok(())
}

fn registry() -> Registry {
    Registry::new(&store::load_config().plugins.registry, network())
}

fn offer_of(offers: &[Offer], id: &str) -> Result<Offer> {
    match offers.iter().find(|offer| offer.id == id) {
        Some(offer) => Ok(offer.clone()),
        None => bail!(
            "{} has no plugin {id}",
            store::load_config().plugins.registry
        ),
    }
}

fn install(machine: &Machine, id: &str) -> Result<()> {
    refuse_built_in(id)?;
    let here = machine.library().find(id);
    if let Some(found) = here
        .iter()
        .find(|found| matches!(found.source, Source::Person | Source::System))
    {
        bail!(
            "{id} is installed already, in {}. `{JOY} plugins update {id}` brings a new version.",
            place(found)
        );
    }
    let registry = registry();
    let offer = offer_of(&registry.index()?.plugins, id)?;
    offer
        .fits()
        .map_err(|mismatch| anyhow::anyhow!(unfit_line(id, &mismatch)))?;
    let module = registry.module(&offer)?;
    let file = machine.library().put(&offer, &module)?;
    let about = format!(
        "Installed {} {} in {}, vendor {}.",
        plain(&offer.name),
        offer.version,
        short_path(&file),
        match signature::maker(&module, &signature::known()) {
            Some(maker) => format!("{maker}, signature valid"),
            None => "unknown".to_string(),
        }
    );
    say(id, Some(&offer.version), true, &about)
}

fn remove(machine: &Machine, id: &str) -> Result<()> {
    refuse_built_in(id)?;
    let here = machine.library().find(id);
    if here.is_empty() {
        bail!("there is no plugin {id} on this machine");
    }
    let removed = machine.library().remove(id)?;
    for found in &removed {
        machine.permissions().forget(found)?;
    }
    let packaged = here.iter().find(|found| found.source == Source::System);
    match packaged {
        Some(found) if removed.is_empty() => bail!("{}", packaged_line(found, Task::Remove)),
        Some(found) => crate::say_after(packaged_line(found, Task::Remove)),
        None => {}
    }
    let files: Vec<String> = removed.iter().map(place).collect();
    say(id, None, true, &format!("Removed {}.", files.join(" and ")))
}

fn update(machine: &Machine, id: Option<&str>) -> Result<()> {
    let ids = match id {
        Some(id) => {
            refuse_built_in(id)?;
            vec![id.to_string()]
        }
        None => machine
            .library()
            .ids()
            .into_iter()
            .filter(|id| !is_built_in(id))
            .collect(),
    };
    let mut own = Vec::new();
    for id in ids {
        let here = machine.library().find(&id);
        match here.iter().find(|found| found.source == Source::Person) {
            Some(found) => own.push(found.clone()),
            None => {
                let line = match here.first() {
                    Some(found) if found.source == Source::System => {
                        packaged_line(found, Task::Update)
                    }
                    Some(found) => format!(
                        "{id} was put into {} by hand, joy does not update it there.",
                        place(found)
                    ),
                    None => format!("there is no plugin {id} on this machine"),
                };
                match here.is_empty() {
                    true => bail!("{line}"),
                    false => crate::say_after(line),
                }
            }
        }
    }
    if own.is_empty() {
        return match output::is_json() {
            true => output::emit(Vec::<Changed>::new()),
            false => {
                println!("There is no plugin to update.");
                Ok(())
            }
        };
    }
    let registry = registry();
    let offers = registry.index()?.plugins;
    let mut done = Vec::new();
    for found in &own {
        done.push(update_one(machine, &registry, &offers, found)?);
    }
    if output::is_json() {
        let changed: Vec<Changed> = done
            .iter()
            .map(|(id, version, changed, _)| Changed {
                id,
                version: version.as_deref(),
                changed: *changed,
            })
            .collect();
        return output::emit(changed);
    }
    for (_, _, _, text) in &done {
        println!("{text}");
    }
    Ok(())
}

type Updated = (String, Option<String>, bool, String);

fn update_one(
    machine: &Machine,
    registry: &Registry,
    offers: &[Offer],
    found: &Found,
) -> Result<Updated> {
    let id = &found.id;
    let now = found
        .load()
        .ok()
        .map(|plugin| plugin.manifest().version.clone());
    let Some(offer) = offers.iter().find(|offer| offer.id == *id) else {
        let text = format!(
            "{id} is not in {}, it stays as it is.",
            store::load_config().plugins.registry
        );
        return Ok((id.clone(), now, false, text));
    };
    if now
        .as_deref()
        .is_some_and(|now| !is_newer(&offer.version, now))
    {
        return Ok((id.clone(), now, false, format!("{id} is up to date.")));
    }
    if let Err(mismatch) = offer.fits() {
        return Ok((id.clone(), now, false, unfit_line(id, &mismatch)));
    }
    let module = registry.module(offer)?;
    machine.library().put(offer, &module)?;
    let text = match now {
        Some(now) => format!("Updated {id} from {now} to {}.", offer.version),
        None => format!("Updated {id} to {}.", offer.version),
    };
    Ok((id.clone(), Some(offer.version.clone()), true, text))
}

fn is_newer(offered: &str, installed: &str) -> bool {
    joy_core::update::marker_ahead(Some(offered), installed).is_some()
}

fn enable(machine: &Machine, root: Option<&Path>, id: &str, force: bool) -> Result<()> {
    if acts_for_an_ai() {
        bail!("only a person allows a plugin");
    }
    let found = machine.library().find(id);
    if found.is_empty() {
        bail!("there is no plugin {id} on this machine; `{JOY} plugins install {id}` installs it");
    }
    for one in &found {
        let refused = one.load().is_ok_and(|plugin| {
            let rights = &plugin.manifest().rights;
            machine.permissions().standing(one, rights) == Ok(Standing::Refused)
        });
        if refused {
            machine.permissions().forget(one)?;
        }
    }
    let first = machine.first(id)?;
    let joins = match root {
        Some(root) if writes_items(&first.plugin.manifest().rights) => may_join(root, id)?,
        _ => false,
    };
    let mut person = None;
    let chosen = match force {
        true => {
            let Some(root) = root else {
                bail!("--force needs a project in which you may manage");
            };
            person = Some(manager(root)?);
            let rights = &first.plugin.manifest().rights;
            machine.permissions().answer(&first.found, rights, true)?;
            first
        }
        false => machine.allowed_one(id, process_host())?,
    };
    if let (true, Some(root)) = (joins, root) {
        let person = match person {
            Some(person) => person,
            None => manager(root)?,
        };
        join(root, &person, &chosen)?;
        return say(
            id,
            Some(&chosen.plugin.manifest().version),
            true,
            &format!("{id} is a member of this project now. Every member may use it."),
        );
    }
    say(
        id,
        Some(&chosen.plugin.manifest().version),
        true,
        &format!("{id} is allowed on this machine."),
    )
}

/// Whether the plugin has to be added to the project. Refused for somebody who
/// may not manage it.
fn may_join(root: &Path, id: &str) -> Result<bool> {
    let project = store::load_project(root)?;
    if !member::can_be_added(&project, id).map_err(anyhow::Error::msg)? {
        return Ok(false);
    }
    let person = joy_core::identity::acting_human_key(root)?;
    let may = Guard::load(root)?
        .check(
            &Action::ManageProject,
            &Identity::new(person.as_str(), None, true),
        )
        .is_allowed();
    if !may {
        bail!("a member with the manage capability has to add {id} to this project first");
    }
    Ok(true)
}

/// The acting person, who has proven themself and may manage the project.
fn manager(root: &Path) -> Result<crate::auth_gate::Unlocked> {
    let project = store::load_project(root)?;
    let person = crate::auth_gate::unlock_acting(root, &project)?;
    let identity = Identity::new(person.member_key.as_str(), None, true);
    Guard::load(root)?
        .check(&Action::ManageProject, &identity)
        .enforce(root, "project", &identity)?;
    Ok(person)
}

fn join(root: &Path, person: &crate::auth_gate::Unlocked, chosen: &Chosen) -> Result<()> {
    let id = &chosen.plugin.manifest().id;
    let operator = Operator {
        member_key: &person.member_key,
        keypair: &person.keypair,
        seed: &person.seed,
    };
    member::add(root, operator, id)?;
    joy_core::git_ops::auto_git_post_command(
        root,
        &format!("plugins enable {id}"),
        &person.member_key,
    );
    Ok(())
}

fn disable(machine: &Machine, root: Option<&Path>, id: &str) -> Result<()> {
    if acts_for_an_ai() {
        bail!("only a person disables a plugin");
    }
    if let Some(root) = root {
        if member::plugins(&store::load_project(root)?)
            .iter()
            .any(|one| one == id)
        {
            let person = manager(root)?;
            let identity = Identity::new(person.member_key.as_str(), None, true);
            member::remove(root, &identity, id)?;
            machine.forget_delegation(id, root)?;
            joy_core::git_ops::auto_git_post_command(
                root,
                &format!("plugins disable {id}"),
                &person.member_key,
            );
            return say(
                id,
                None,
                true,
                &format!("{id} is no longer a member of this project."),
            );
        }
    }
    let chosen = match machine.first(id) {
        Ok(chosen) => chosen,
        Err(Error::NotAllowed(_)) => {
            return say(
                id,
                None,
                false,
                &format!("{id} is not allowed on this machine."),
            )
        }
        Err(error) => return Err(error.into()),
    };
    machine
        .permissions()
        .answer(&chosen.found, &chosen.plugin.manifest().rights, false)?;
    say(
        id,
        None,
        true,
        &format!("{id} is not allowed on this machine any more."),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Task {
    Remove,
    Update,
}

/// The sentence for a plugin a package put on this machine.
fn packaged_line(found: &Found, task: Task) -> String {
    let id = &found.id;
    let does = match task {
        Task::Remove => "removes",
        Task::Update => "updates",
    };
    let command = found
        .file
        .as_deref()
        .and_then(|file| package_command(file, id, task));
    match command {
        Some(command) => format!("{id} came as a package: `{command}` {does} it."),
        None => format!(
            "{id} lies in {}, whoever put it there {does} it.",
            place(found)
        ),
    }
}

fn package_command(file: &Path, id: &str, task: Task) -> Option<String> {
    if cfg!(windows) {
        let verb = match task {
            Task::Remove => "uninstall",
            Task::Update => "upgrade",
        };
        return Some(format!("winget {verb} joyint.{id}"));
    }
    let real = std::fs::canonicalize(file).ok()?;
    if let Some(formula) = homebrew_formula(&real) {
        return Some(match task {
            Task::Remove => format!("brew uninstall {formula}"),
            Task::Update => format!("brew upgrade {formula}"),
        });
    }
    let path = real.to_str()?;
    let (remove, update, package) = if let Some(out) = asked("pacman", &["-Qqo", path]) {
        ("sudo pacman -R", "sudo pacman -Syu", out)
    } else if let Some(out) = asked("dpkg", &["-S", path]) {
        let package = out.split(':').next()?.to_string();
        (
            "sudo apt remove",
            "sudo apt install --only-upgrade",
            package,
        )
    } else {
        let package = asked("rpm", &["-qf", "--qf", "%{NAME}", path])?;
        ("sudo dnf remove", "sudo dnf upgrade", package)
    };
    let verb = match task {
        Task::Remove => remove,
        Task::Update => update,
    };
    Some(format!("{verb} {package}"))
}

/// The formula a file in Homebrew's Cellar belongs to.
fn homebrew_formula(file: &Path) -> Option<String> {
    let mut parts = file.iter().skip_while(|part| *part != "Cellar");
    parts.next()?;
    Some(parts.next()?.to_str()?.to_string())
}

/// What a package manager answers, `None` where it is not here or does not
/// know the file.
fn asked(program: &str, args: &[&str]) -> Option<String> {
    let program = joy_process::resolve(program)?;
    let out = joy_process::command(program).args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let line = text.lines().next()?.trim().to_string();
    (out.status.success() && !line.is_empty()).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_in_the_cellar_names_its_formula() {
        let file = Path::new("/opt/homebrew/Cellar/joy-bi/1.0.0/lib/joy/plugins/bi/bi.wasm");
        assert_eq!(homebrew_formula(file).as_deref(), Some("joy-bi"));
        assert_eq!(
            homebrew_formula(Path::new("/usr/lib/joy/plugins/bi/bi.wasm")),
            None
        );
    }

    #[test]
    fn only_a_later_version_is_an_update() {
        assert!(is_newer("1.10.0", "1.9.0"));
        assert!(!is_newer("1.9.0", "1.9.0"));
        assert!(!is_newer("1.9.0", "1.10.0"));
    }
}
