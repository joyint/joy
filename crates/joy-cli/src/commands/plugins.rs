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
use joy_plugins::local::{package_command, Chosen, Found, Machine, PackageTask, Source, Standing};
use joy_plugins::registry::{Offer, Registry};
use joy_plugins::rights::{writes_items, Listed};
use joy_plugins::signature;
use joy_plugins::Word;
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
    /// Install a plugin on this machine, from the registry or from a file
    Install(InstallArgs),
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
struct InstallArgs {
    /// Plugin ID (e.g. msplanner), or a .wasm or ZIP file of a plugin
    what: String,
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
        PluginsCommand::Install(args) => install(&machine, &args.what),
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
    /// How the plugin stands in the open project, for one that is on there.
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<Stated>,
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
        vendor: found
            .maker
            .as_deref()
            .map(|maker| signature::shown(maker).to_string()),
        rights: None,
        permission: None,
        member: None,
        problem: None,
        state: None,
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

/// What a plugin says about its state.
#[derive(Serialize)]
struct Stated {
    /// `ready`, `needs-setup`, `needs-sign-in`, `pending` or `unknown`.
    word: &'static str,
    sentence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    nodes: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
}

fn stated(machine: &Machine, root: Option<&Path>, id: &str) -> Option<Stated> {
    let chosen = machine.first(id).ok()?;
    let scope = machine
        .call(&chosen, &crate::plugins::asking(root), false)
        .ok()?;
    let state = chosen.plugin.state(&scope)?;
    Some(Stated {
        word: match state.word {
            Word::Ready => "ready",
            Word::NeedsSetup => "needs-setup",
            Word::NeedsSignIn => "needs-sign-in",
            Word::Pending => "pending",
            Word::Unknown => "unknown",
        },
        sentence: state.sentence,
        nodes: state
            .nodes
            .and_then(|text| serde_json::from_str(&text).ok()),
        command: state.command,
    })
}

/// Asks every plugin that is on in the project, side by side, so that a slow
/// one does not hold the others.
fn add_states(machine: &Machine, root: Option<&Path>, rows: &mut [Row]) {
    let on = |row: &Row| row.permission == Some("allowed") && row.member != Some(false);
    let asked: Vec<(usize, Option<Stated>)> = std::thread::scope(|scope| {
        let threads: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| on(row))
            .map(|(at, row)| {
                let id = row.id.clone();
                scope.spawn(move || (at, stated(machine, root, &id)))
            })
            .collect();
        threads.into_iter().filter_map(|t| t.join().ok()).collect()
    });
    for (at, state) in asked {
        rows[at].state = state;
    }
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
    add_states(machine, root, &mut rows);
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
    if let Some(state) = &row.state {
        line("Standing", &plain(&state.sentence));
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
    Registry::new(&registry_address(), network())
}

fn registry_address() -> String {
    store::load_config_at(root().as_deref()).plugins.registry
}

fn offer_of(offers: &[Offer], id: &str) -> Result<Offer> {
    match offers.iter().find(|offer| offer.id == id) {
        Some(offer) => Ok(offer.clone()),
        None => bail!("{} has no plugin {id}", registry_address()),
    }
}

/// The file `what` names, where it is a `.wasm` or a ZIP file.
fn local_file(what: &str) -> Result<Option<PathBuf>> {
    let path = Path::new(what);
    let ends = |ending: &str| {
        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case(ending))
    };
    if !ends("wasm") && !ends("zip") {
        return Ok(None);
    }
    if !path.is_file() {
        bail!("{what} is no file");
    }
    Ok(Some(path.to_path_buf()))
}

fn install_file(machine: &Machine, file: &Path) -> Result<()> {
    let size = std::fs::metadata(file)?.len();
    if size > joy_plugins::package::LARGEST as u64 {
        bail!("{} is larger than 16 MB", short_path(file));
    }
    let bytes = std::fs::read(file)?;
    let is_zip = file
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"));
    let (named, module) = match is_zip {
        true => {
            let unpacked = joy_plugins::package::unpack(&bytes).map_err(anyhow::Error::msg)?;
            (Some(unpacked.id), unpacked.module)
        }
        false => (None, bytes),
    };
    let offer = Offer::of(&module).map_err(|e| anyhow::anyhow!("{}: {e}", short_path(file)))?;
    if let Some(named) = named.filter(|named| *named != offer.id) {
        bail!(
            "The file is named {named}.wasm, but the plugin in it is called {}.",
            offer.id
        );
    }
    if semver::Version::parse(&offer.version).is_err() {
        bail!(
            "The plugin's version {} is none; it has to look like 1.2.0.",
            offer.version
        );
    }
    let id = offer.id.clone();
    refuse_built_in(&id)?;
    offer
        .fits()
        .map_err(|mismatch| anyhow::anyhow!(unfit_line(&id, &mismatch)))?;
    refuse_installed(machine, &id)?;
    put(machine, &offer, &module)
}

fn refuse_installed(machine: &Machine, id: &str) -> Result<()> {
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
    Ok(())
}

fn put(machine: &Machine, offer: &Offer, module: &[u8]) -> Result<()> {
    let file = machine.library().put(offer, module)?;
    let about = format!(
        "Installed {} {} in {}, vendor {}.",
        plain(&offer.name),
        offer.version,
        short_path(&file),
        match signature::maker(module, &signature::known()) {
            Some(maker) => format!("{}, signature valid", signature::shown(maker)),
            None => "unknown".to_string(),
        }
    );
    say(&offer.id, Some(&offer.version), true, &about)
}

fn install(machine: &Machine, id: &str) -> Result<()> {
    if let Some(file) = local_file(id)? {
        return install_file(machine, &file);
    }
    refuse_built_in(id)?;
    refuse_installed(machine, id)?;
    let registry = registry();
    let offer = offer_of(&registry.index()?.plugins, id)?;
    offer
        .fits()
        .map_err(|mismatch| anyhow::anyhow!(unfit_line(id, &mismatch)))?;
    let module = registry.module(&offer)?;
    put(machine, &offer, &module)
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
    let project = here.iter().find(|found| found.source == Source::Project);
    match project {
        Some(found) if removed.is_empty() => bail!(
            "{id} is a file of this project, in {}; joy does not remove it. \
             `{JOY} plugins disable {id}` takes it out of use",
            place(found)
        ),
        Some(found) => crate::say_after(format!(
            "The copy in {} belongs to the project and stays.",
            place(found)
        )),
        None => {}
    }
    let packaged = here.iter().find(|found| found.source == Source::System);
    match packaged {
        Some(found) if removed.is_empty() => bail!("{}", packaged_line(found, PackageTask::Remove)),
        Some(found) => crate::say_after(packaged_line(found, PackageTask::Remove)),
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
                        packaged_line(found, PackageTask::Update)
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
        let text = format!("{id} is not in {}, it stays as it is.", registry_address());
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
    // Before anything is stored: a person who cannot add the member is not
    // asked, and nothing is answered for them.
    let mut person = match (joins, root) {
        (true, Some(root)) => Some(manager(root)?),
        _ => None,
    };
    let chosen = match force {
        true => {
            let Some(root) = root else {
                bail!("--force needs a project in which you may manage");
            };
            if person.is_none() {
                person = Some(manager(root)?);
            }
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

/// The sentence for a plugin a package put on this machine.
fn packaged_line(found: &Found, task: PackageTask) -> String {
    let id = &found.id;
    let does = match task {
        PackageTask::Remove => "removes",
        PackageTask::Update => "updates",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wasm_or_zip_file_is_installed_and_an_id_is_fetched() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("example.wasm");
        std::fs::write(&file, b"x").unwrap();
        let named = file.to_str().unwrap();
        assert_eq!(local_file(named).unwrap(), Some(file.clone()));
        assert_eq!(local_file("msplanner").unwrap(), None);
        let missing = dir.path().join("none.zip");
        let error = local_file(missing.to_str().unwrap()).unwrap_err();
        assert!(error.to_string().ends_with("is no file"), "{error}");
    }

    #[test]
    fn only_a_later_version_is_an_update() {
        assert!(is_newer("1.10.0", "1.9.0"));
        assert!(!is_newer("1.9.0", "1.9.0"));
        assert!(!is_newer("1.9.0", "1.10.0"));
    }
}
