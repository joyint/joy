// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a person allowed each plugin on this machine.

use std::collections::BTreeSet;
use std::path::PathBuf;

use joy_core::plugins::files::valid_id;
use joy_core::plugins::Error;
use joy_core::util::{file_lock, private_file};
use serde::{Deserialize, Serialize};

use super::Found;
use crate::rights::{within, Listed, Rights};

const BUILT_IN: &str = "built-in";
const ALLOWED: &str = "JOY_PLUGINS_ALLOWED";
const LONGEST_ALLOWED: usize = 2048;

/// A person's answer for a plugin at one place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Answer {
    plugin: String,
    place: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    maker: Option<String>,
    /// SHA-256 of the file the person was asked about.
    content: String,
    allowed: bool,
    rights: Listed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Allowed,
    Refused,
    /// The person has to be asked.
    Open,
}

pub struct Permissions {
    file: PathBuf,
}

impl Permissions {
    /// The answers of the person this process belongs to.
    pub fn new() -> Result<Permissions, Error> {
        let state = joy_core::store::state_base_dir().ok_or_else(|| {
            Error::Unavailable("joy finds no place for permissions: HOME is unset".into())
        })?;
        Ok(Permissions {
            file: state.join("joy").join("plugins").join("permissions.json"),
        })
    }

    /// The answer that holds for `found` now that it asks for `rights`. It was
    /// given for this place, and for the same file or the same known maker.
    pub fn standing(&self, found: &Found, rights: &Rights) -> Result<Standing, Error> {
        if allowed_here(std::env::var(ALLOWED).ok().as_deref(), found) {
            return Ok(Standing::Allowed);
        }
        let place = place(found);
        let answer = self.read()?.into_iter().find(|answer| {
            answer.plugin == found.id
                && answer.place == place
                && (answer.content == found.content
                    || (found.maker.is_some() && answer.maker == found.maker))
        });
        Ok(match answer {
            Some(answer) if !answer.allowed => Standing::Refused,
            Some(answer) if within(rights, &Rights::from(&answer.rights)) => Standing::Allowed,
            _ => Standing::Open,
        })
    }

    pub fn answer(&self, found: &Found, rights: &Rights, allowed: bool) -> Result<(), Error> {
        let answer = Answer {
            plugin: found.id.clone(),
            place: place(found),
            maker: found.maker.clone(),
            content: found.content.clone(),
            allowed,
            rights: Listed::from(rights),
        };
        self.change(|answers| {
            answers.retain(|one| (&one.plugin, &one.place) != (&answer.plugin, &answer.place));
            answers.push(answer);
        })
    }

    /// The person is asked again the next time.
    pub fn forget(&self, found: &Found) -> Result<(), Error> {
        let place = place(found);
        self.change(|answers| {
            answers.retain(|one| one.plugin != found.id || one.place != place);
        })
    }

    fn read(&self) -> Result<Vec<Answer>, Error> {
        let unreadable = |e: &dyn std::fmt::Display| {
            Error::Failed(format!("{} cannot be read: {e}", self.file.display()))
        };
        match std::fs::read(&self.file) {
            Ok(text) => serde_json::from_slice(&text).map_err(|e| unreadable(&e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(unreadable(&e)),
        }
    }

    fn change(&self, change: impl FnOnce(&mut Vec<Answer>)) -> Result<(), Error> {
        let failed = |e: &dyn std::fmt::Display| {
            Error::Failed(format!("{} cannot be written: {e}", self.file.display()))
        };
        if let Some(dir) = self.file.parent() {
            private_file::create_private_dir_all(dir).map_err(|e| failed(&e))?;
        }
        let _held =
            file_lock::exclusive(&self.file.with_extension("lock"), file_lock::DEFAULT_WAIT)
                .map_err(|e| failed(&e))?;
        let before = self.read()?;
        let mut answers = before.clone();
        change(&mut answers);
        if answers == before {
            return Ok(());
        }
        let text = serde_json::to_vec_pretty(&answers).map_err(|e| failed(&e))?;
        private_file::write_private(&self.file, &text).map_err(|e| failed(&e))?;
        crate::adapter::forget_answers();
        Ok(())
    }
}

fn place(found: &Found) -> String {
    match &found.file {
        None => BUILT_IN.to_string(),
        Some(file) => std::fs::canonicalize(file)
            .unwrap_or_else(|_| file.clone())
            .display()
            .to_string(),
    }
}

/// Whether whoever runs this machine allowed the plugin for everybody on it,
/// which counts for plugins of a known maker alone.
fn allowed_here(list: Option<&str>, found: &Found) -> bool {
    found.maker.is_some() && allowed_ids(list.unwrap_or_default()).contains(found.id.as_str())
}

/// The ids in the list, none at all where one of them is not an id.
fn allowed_ids(list: &str) -> BTreeSet<&str> {
    let ids: BTreeSet<&str> = list.split(',').collect();
    match list.len() <= LONGEST_ALLOWED && ids.iter().all(|id| valid_id(id)) {
        true => ids,
        false => BTreeSet::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_allowed_plugins_is_plain() {
        assert_eq!(allowed_ids("bi,github"), BTreeSet::from(["bi", "github"]));
        for bad in ["", "bi,", "bi, github", "Bi", "../bi"] {
            assert!(allowed_ids(bad).is_empty(), "{bad:?}");
        }
        let long = vec!["plugin"; 400].join(",");
        assert!(allowed_ids(&long).is_empty());
    }
}
