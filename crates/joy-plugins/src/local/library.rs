// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugins of this machine: the built-in ones, then those in the plugin
//! directories, each at `<id>/<id>.wasm`.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::SystemTime;

use joy_core::plugins::files::valid_id;
use joy_core::plugins::Error;
use joy_core::util::private_file;
use sha2::{Digest, Sha256};

use super::Holder;
use crate::built_in::{built_in, is_built_in};
use crate::registry::Offer;
use crate::signature::{self, Maker, JOYINT};
use crate::version::{self, Mismatch, Parts};
use crate::{LoadError, Plugin};

/// The plugin directories in the order they are searched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Places {
    pub project: Option<PathBuf>,
    pub person: Option<PathBuf>,
    pub system: Vec<PathBuf>,
}

impl Places {
    /// `root` is the open project.
    pub fn of_this_machine(root: Option<&Path>) -> Places {
        Places {
            project: root.map(|root| joy_core::store::joy_dir(root).join("plugins")),
            person: joy_core::store::data_base_dir().map(|dir| dir.join("joy").join("plugins")),
            system: system_places(),
        }
    }
}

#[cfg(windows)]
fn system_places() -> Vec<PathBuf> {
    std::env::var_os("ProgramFiles")
        .map(|dir| PathBuf::from(dir).join("joy").join("plugins"))
        .into_iter()
        .collect()
}

/// The folder of the app this process belongs to, and Homebrew's.
#[cfg(target_os = "macos")]
fn system_places() -> Vec<PathBuf> {
    let app = std::env::current_exe().ok().and_then(|program| {
        let contents = program.parent()?.parent()?;
        (contents.file_name()? == "Contents").then(|| contents.join("Resources"))
    });
    app.into_iter()
        .chain(["/opt/homebrew/lib".into(), "/usr/local/lib".into()])
        .map(|dir: PathBuf| dir.join("joy").join("plugins"))
        .collect()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system_places() -> Vec<PathBuf> {
    vec![PathBuf::from("/usr/lib/joy/plugins")]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    BuiltIn,
    Project,
    Person,
    System,
}

/// One plugin file, or a built-in plugin.
#[derive(Debug, Clone)]
pub struct Found {
    pub id: String,
    pub source: Source,
    /// `None` for a built-in plugin.
    pub file: Option<PathBuf>,
    /// The maker whose signature is valid, `None` for an unknown one.
    pub maker: Option<String>,
    /// SHA-256 of the module.
    pub(crate) content: String,
    module: Cow<'static, [u8]>,
}

/// A file's time of change, its size and what was found in it.
type Read = (SystemTime, u64, Found);

static READ: LazyLock<Mutex<HashMap<PathBuf, Read>>> = LazyLock::new(Mutex::default);
static LOADED: LazyLock<Mutex<HashMap<String, Arc<Plugin>>>> = LazyLock::new(Mutex::default);

fn held<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

impl Found {
    fn new(
        id: &str,
        source: Source,
        file: Option<PathBuf>,
        maker: Option<String>,
        module: Cow<'static, [u8]>,
    ) -> Found {
        Found {
            id: id.to_string(),
            source,
            file,
            maker,
            content: hex::encode(Sha256::digest(&module)),
            module,
        }
    }

    /// Whether this joy and the module fit together; the module is not started.
    pub fn parts(&self) -> Result<Parts, Mismatch> {
        version::parts_of(&self.module)
    }

    /// The plugin, the same one for as long as the file stays the same.
    pub fn load(&self) -> Result<Arc<Plugin>, LoadError> {
        if let Some(plugin) = held(&LOADED).get(&self.content) {
            return self.named(plugin.clone());
        }
        let plugin = Arc::new(Plugin::load(&self.module)?);
        let plugin = held(&LOADED)
            .entry(self.content.clone())
            .or_insert(plugin)
            .clone();
        self.named(plugin)
    }

    fn named(&self, plugin: Arc<Plugin>) -> Result<Arc<Plugin>, LoadError> {
        match plugin.manifest().id == self.id {
            true => Ok(plugin),
            false => Err(LoadError::Broken(format!(
                "its file is named {}, and the plugin in it {}",
                self.id,
                plugin.manifest().id
            ))),
        }
    }

    /// Whom the plugin's credentials belong to.
    pub fn holder(&self) -> Holder {
        match (&self.maker, &self.file) {
            (None, Some(file)) => Holder::File(file.clone()),
            (maker, _) => Holder::Maker(maker.clone().unwrap_or_else(|| JOYINT.to_string())),
        }
    }

    fn version(&self) -> Option<semver::Version> {
        semver::Version::parse(&self.load().ok()?.manifest().version).ok()
    }
}

pub struct Library {
    places: Places,
    makers: Vec<Maker>,
}

impl Library {
    /// `makers` are those whose signature counts, see [`signature::known`].
    pub fn new(places: Places, makers: Vec<Maker>) -> Library {
        Library { places, makers }
    }

    /// The ids of all plugins, the built-in ones first.
    pub fn ids(&self) -> Vec<String> {
        let mut others = BTreeSet::new();
        for (_, place) in self.places() {
            let entries = std::fs::read_dir(place).into_iter().flatten().flatten();
            others.extend(
                entries
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .filter(|id| valid_id(id) && !is_built_in(id) && file_in(place, id).is_file()),
            );
        }
        built_in()
            .iter()
            .map(|plugin| plugin.id.to_string())
            .chain(others)
            .collect()
    }

    /// Every file of the plugin `id`; the first one the person accepts applies.
    pub fn find(&self, id: &str) -> Vec<Found> {
        if let Some(plugin) = built_in().iter().find(|plugin| plugin.id == id) {
            return vec![Found::new(
                id,
                Source::BuiltIn,
                None,
                Some(JOYINT.to_string()),
                Cow::Borrowed(plugin.module),
            )];
        }
        if !valid_id(id) {
            return Vec::new();
        }
        let mut found: Vec<Found> = self
            .places()
            .filter_map(|(source, place)| self.read(id, source, file_in(place, id)))
            .collect();
        self.newer_first(&mut found);
        found
    }

    /// Where the person and the system have a plugin of the same maker, the
    /// newer one comes first.
    fn newer_first(&self, found: &mut Vec<Found>) {
        let Some(own) = found.iter().position(|one| one.source == Source::Person) else {
            return;
        };
        let newer = found[own + 1..].iter().position(|one| {
            one.maker.is_some()
                && one.maker == found[own].maker
                && one.content != found[own].content
                && one.version() > found[own].version()
        });
        if let Some(newer) = newer {
            let one = found.remove(own + 1 + newer);
            found.insert(own, one);
        }
    }

    fn places(&self) -> impl Iterator<Item = (Source, &Path)> {
        let project = self.places.project.iter().map(|dir| (Source::Project, dir));
        let person = self.places.person.iter().map(|dir| (Source::Person, dir));
        let system = self.places.system.iter().map(|dir| (Source::System, dir));
        project
            .chain(person)
            .chain(system)
            .map(|(source, dir)| (source, dir.as_path()))
    }

    fn read(&self, id: &str, source: Source, file: PathBuf) -> Option<Found> {
        let about = file.metadata().ok()?;
        let changed = about.modified().ok()?;
        if let Some((at, size, found)) = held(&READ).get(&file) {
            if (*at, *size) == (changed, about.len()) && found.source == source {
                return Some(found.clone());
            }
        }
        let module = match std::fs::read(&file) {
            Ok(module) => module,
            Err(error) => {
                tracing::warn!(file = %file.display(), %error, "a plugin cannot be read");
                return None;
            }
        };
        let maker = signature::maker(&module, &self.makers).map(str::to_string);
        let found = Found::new(id, source, Some(file.clone()), maker, Cow::Owned(module));
        held(&READ).insert(file, (changed, about.len(), found.clone()));
        Some(found)
    }

    /// The file `install` and `update` write.
    pub fn own_file(&self, id: &str) -> Result<PathBuf, Error> {
        let place = self.places.person.as_deref().ok_or_else(|| {
            Error::Unavailable("joy finds no place for plugins: HOME is unset".into())
        })?;
        Ok(file_in(place, id))
    }

    /// Puts a module from a registry into the person's directory, in place of
    /// one that is there.
    pub fn put(&self, offer: &Offer, module: &[u8]) -> Result<PathBuf, Error> {
        let named = &offer.id;
        if !valid_id(named) || is_built_in(named) {
            return Err(Error::Invalid(format!("{named} is no plugin to install")));
        }
        let plugin = Plugin::load(module).map_err(|e| Error::Failed(format!("{named}: {e}")))?;
        let manifest = plugin.manifest();
        if manifest.id != *named || manifest.version != offer.version {
            return Err(Error::Failed(format!(
                "the file for {named} {} holds {} {}",
                offer.version, manifest.id, manifest.version
            )));
        }
        let file = self.own_file(named)?;
        let failed =
            |e: std::io::Error| Error::Failed(format!("{} cannot be written: {e}", file.display()));
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(failed)?;
        }
        private_file::write_private(&file, module).map_err(failed)?;
        Ok(file)
    }

    /// Removes the plugin's file of the person; a file of the project is the
    /// project's own. The ones removed come back.
    pub fn remove(&self, id: &str) -> Result<Vec<Found>, Error> {
        let mut own = self.find(id);
        own.retain(|found| found.source == Source::Person);
        for file in own.iter().filter_map(|found| found.file.as_deref()) {
            std::fs::remove_file(file)
                .map_err(|e| Error::Failed(format!("{} cannot be removed: {e}", file.display())))?;
            if let Some(dir) = file.parent() {
                // Fails where the plugin's settings are in it, which stay.
                let _ = std::fs::remove_dir(dir);
            }
        }
        Ok(own)
    }
}

fn file_in(place: &Path, id: &str) -> PathBuf {
    place.join(id).join(format!("{id}.wasm"))
}
