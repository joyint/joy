// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugins of this machine and the person at its terminal.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use joy_core::host::{process_host, HostKind};
use joy_core::plugins::remote::Asking;
use joy_core::plugins::Error;
use joy_core::store;
use joy_plugins::local::{Found, Library, Machine, Person, Places, Redirects, Unlocked};
use joy_plugins::rights::{Listed, ListedHost};
use joy_plugins::services::{Redirect, Ui};
use joy_plugins::{signature, Manifest, Mismatch, Network, Policy, Remotes};

use crate::JOY;

/// The project the command runs in.
pub fn root() -> Option<PathBuf> {
    store::find_project_root(&std::env::current_dir().ok()?)
}

pub fn network() -> Arc<Network> {
    static NETWORK: LazyLock<Arc<Network>> =
        LazyLock::new(|| Arc::new(Network::new(Policy::default()).of_project(root())));
    NETWORK.clone()
}

pub fn library(root: Option<&Path>) -> Library {
    Library::new(Places::of_this_machine(root), signature::known())
}

pub fn machine(root: Option<&Path>) -> Result<Machine, Error> {
    Machine::new(library(root), Arc::new(AtTerminal), network())
}

pub fn asking(root: Option<&Path>) -> Asking {
    Asking {
        root: root.map(Path::to_path_buf),
        ..Asking::rootless()
    }
}

pub fn ids() -> Vec<String> {
    library(root().as_deref()).ids()
}

/// Lets joy-core ask the plugins about remotes.
pub fn register() {
    match machine(root().as_deref()) {
        Ok(machine) => {
            joy_core::plugins::remote::register(Arc::new(Remotes::new(Arc::new(machine))))
        }
        Err(error) => tracing::warn!(%error, "no plugins"),
    }
}

/// Says which of the project's plugins this joy cannot load.
pub fn say_unfit() {
    let Some(root) = root() else { return };
    let library = library(Some(&root));
    if library
        .ids()
        .iter()
        .all(|id| joy_plugins::built_in::is_built_in(id))
    {
        return;
    }
    let (Ok(project), Ok(machine)) = (store::load_project(&root), machine(Some(&root))) else {
        return;
    };
    let members = joy_core::auth::plugin::plugins(&project);
    for (id, mismatch) in machine.unfit(&members) {
        crate::say_after(unfit_line(&id, &mismatch));
    }
}

/// Why a plugin is not loaded and the command that helps.
pub fn unfit_line(id: &str, mismatch: &Mismatch) -> String {
    match mismatch {
        Mismatch::JoyTooOld => {
            format!("The plugin {id} is not loaded, it needs a newer joy: run `{JOY} update`")
        }
        Mismatch::PluginTooOld => format!(
            "The plugin {id} is not loaded, it was made for an older joy: run `{JOY} plugins update {id}`"
        ),
        Mismatch::NoPlugin => format!("The plugin {id} is not loaded: its file is no joy plugin"),
    }
}

/// The path as a person writes it.
pub fn short_path(path: &Path) -> String {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    match home.and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(below) => Path::new("~").join(below).display().to_string(),
        None => path.display().to_string(),
    }
}

pub fn place(found: &Found) -> String {
    match &found.file {
        Some(file) => short_path(file),
        None => "built into joy".to_string(),
    }
}

pub fn vendor(found: &Found) -> String {
    match (&found.maker, &found.file) {
        (Some(maker), Some(_)) => format!("{}, signature valid", signature::shown(maker)),
        (Some(maker), None) => signature::shown(maker).to_string(),
        (None, _) => "unknown".to_string(),
    }
}

/// What a plugin asks for, as rows of a name and its lines.
pub fn rights_rows(rights: &Listed) -> Vec<(&'static str, Vec<String>)> {
    let network = rights.network.iter().map(|host| match host {
        ListedHost::Server(name) => name.clone(),
        ListedHost::Remotes => "the servers of the project's remotes it handles".to_string(),
        ListedHost::Setting(key) => format!("the server you enter for {key}"),
    });
    let or_none = |lines: Vec<String>| match lines.is_empty() {
        true => vec!["none".to_string()],
        false => lines,
    };
    let mut rows = vec![
        ("Network", or_none(network.collect())),
        ("Items", or_none(rights.items.clone())),
        ("Commands", or_none(rights.commands.clone())),
    ];
    if !rights.environment.is_empty() {
        rows.push(("Environment", rights.environment.clone()));
    }
    if rights.vouches_identity {
        rows.push(("Identity", vec!["tells joy who you are".to_string()]));
    }
    rows
}

/// The list a person decides on.
fn request(found: &Found, manifest: &Manifest) -> String {
    let mut text = format!(
        "{} {}\n\n",
        plain(&manifest.display),
        plain(&manifest.version)
    );
    let mut row = |name: &str, lines: &[String]| {
        for (i, line) in lines.iter().enumerate() {
            let name = if i == 0 { name } else { "" };
            text.push_str(&format!("  {name:<11}  {}\n", plain(line)));
        }
    };
    row("Place", &[place(found)]);
    row("Vendor", &[vendor(found)]);
    for (name, lines) in rights_rows(&Listed::from(&manifest.rights)) {
        row(name, &lines);
    }
    text
}

/// Text of a plugin without control or invisible formatting characters, which
/// could rewrite what a terminal shows.
pub fn plain(text: &str) -> String {
    joy_plugins::text::plain(text)
}

struct AtTerminal;

impl Person for AtTerminal {
    fn ui(&self) -> Arc<dyn Ui> {
        Arc::new(Terminal::default())
    }

    fn allows(&self, found: &Found, manifest: &Manifest) -> Option<bool> {
        let mut out = std::io::stderr();
        let _ = writeln!(out, "{}", request(found, manifest));
        let stdin = std::io::stdin();
        crate::prompt::answer("Allow?", false, &mut stdin.lock(), &mut out).ok()?
    }

    fn is_missed(&self, manifest: &Manifest) {
        static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if said.insert(manifest.id.clone()) {
            crate::say_after(format!(
                "The plugin {} waits for your permission: run `{JOY} plugins enable {}`",
                plain(&manifest.display),
                manifest.id
            ));
        }
    }

    fn unlock(&self, root: &Path, _: HostKind) -> Result<Unlocked, Error> {
        let failed = |e: &dyn std::fmt::Display| Error::NotAllowed(e.to_string());
        let project = store::load_project(root).map_err(|e| failed(&e))?;
        let open = crate::auth_gate::unlock_acting(root, &project).map_err(|e| failed(&e))?;
        Ok(Unlocked {
            member_key: open.member_key,
            keypair: open.keypair,
            seed: open.seed,
        })
    }
}

/// The terminal during one call of a plugin.
#[derive(Default)]
struct Terminal {
    redirects: Redirects,
}

impl Ui for Terminal {
    fn show(&self, nodes: &str) {
        match serde_json::from_str(nodes) {
            Ok(node) => crate::nodes::print(&node),
            Err(error) => tracing::warn!(%error, "a plugin shows something unreadable"),
        }
    }

    fn ask(&self, prompt: &str, secret: bool) -> Option<String> {
        let prompt = format!("{} ", plain(prompt).trim_end());
        if secret {
            return crate::commands::auth::hidden_line(&prompt).ok();
        }
        eprint!("{prompt}");
        let mut line = String::new();
        let read = std::io::stdin().lock().read_line(&mut line).ok()?;
        (read > 0).then(|| line.trim_end_matches(['\r', '\n']).to_string())
    }

    fn open_url(&self, url: &str) -> bool {
        open_in_browser(url)
    }

    fn open_redirect(&self) -> Option<Redirect> {
        self.redirects.open()
    }

    fn await_redirect(&self, state: &str, wait: Duration) -> Option<String> {
        self.redirects.wait(state, wait, || self.cancelled())
    }

    fn cancelled(&self) -> bool {
        false
    }
}

fn open_in_browser(url: &str) -> bool {
    let (program, args): (&str, &[&str]) = if cfg!(windows) {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else if cfg!(target_os = "macos") {
        ("open", &[])
    } else if ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
    {
        ("xdg-open", &[])
    } else {
        return false;
    };
    let Some(program) = joy_process::resolve(program) else {
        return false;
    };
    let null = std::process::Stdio::null;
    joy_process::command(program)
        .args(args)
        .arg(url)
        .stdin(null())
        .stdout(null())
        .stderr(null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Whether the command acts for an AI member.
pub fn acts_for_an_ai() -> bool {
    process_host() == HostKind::Delegated || joy_core::identity::carries_ai_session()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn empty_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        for name in [
            "HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "LOCALAPPDATA",
            "APPDATA",
        ] {
            std::env::set_var(name, home.path());
        }
        std::env::set_var("USERPROFILE", home.path());
        let programs = home.path().join("programs");
        std::fs::create_dir(&programs).unwrap();
        std::env::set_var("PATH", &programs);
        for name in ["http_proxy", "https_proxy", "all_proxy"] {
            std::env::remove_var(name);
            std::env::remove_var(name.to_uppercase());
        }
        home
    }

    /// The example plugin in the person's directory of an empty home.
    fn example() -> (tempfile::TempDir, Machine) {
        let home = empty_home();
        let file = home.path().join("joy/plugins/example/example.wasm");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, joy_test_plugin::EXAMPLE).unwrap();
        let machine = machine(None).unwrap();
        (home, machine)
    }

    #[test]
    fn a_person_sees_place_vendor_and_every_right_before_they_decide() {
        let (_home, machine) = example();
        let chosen = machine.first("example").unwrap();
        assert_eq!(
            request(&chosen.found, chosen.plugin.manifest())
                .replace(std::path::MAIN_SEPARATOR, "/"),
            "\
Example 1.2.3

  Place        ~/joy/plugins/example/example.wasm
  Vendor       unknown
  Network      the servers of the project's remotes it handles
               the server you enter for server
  Items        read
               create
  Commands     echo --name <name>
  Environment  EXAMPLE_TOKEN
  Identity     tells joy who you are
"
        );
    }

    #[test]
    fn a_built_in_plugin_names_its_company_as_vendor() {
        let (_home, machine) = example();
        let chosen = machine.first("github").unwrap();
        assert_eq!(vendor(&chosen.found), "Joydev GmbH");
    }

    #[test]
    fn a_plugin_cannot_rewrite_the_question() {
        assert_eq!(
            plain("graph\u{1b}[2K\r.example.com\n\u{202e}"),
            "graph[2K.example.com"
        );
    }

    #[test]
    fn a_plugin_that_does_not_fit_names_the_update() {
        assert!(unfit_line("bi", &Mismatch::JoyTooOld).ends_with("update`"));
        assert!(unfit_line("bi", &Mismatch::PluginTooOld).contains("plugins update bi"));
    }
}
