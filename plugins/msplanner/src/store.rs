// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What the plugin remembers: for everybody in the project which task belongs
//! to which item and what both sides last agreed on, and on this machine how
//! far the sync is.

use std::collections::{BTreeMap, BTreeSet};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::host::{Error, Host, Scope};
use crate::mapping::Values;

const ITEM: &str = "item/";
const STATE: &str = "state";
const PEOPLE: &str = "people";

/// One item's task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub plan: String,
    pub task: String,
    /// The task was deleted in Planner. It comes back when the item differs
    /// from `agreed`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// The name of the bucket the task belongs in.
    pub bucket: String,
    pub agreed: Values,
    /// The assignees of `agreed` that Planner does not know.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub absent: Vec<String>,
    /// The item was encrypted, so `agreed` has neither its title nor its
    /// description.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub encrypted: bool,
}

/// The links of one plan, by item.
pub fn links(host: &dyn Host, plan: &str) -> Result<BTreeMap<String, Link>, Error> {
    let mut links = BTreeMap::new();
    for key in host.data_keys(Scope::Shared)? {
        let Some(item) = key.strip_prefix(ITEM) else {
            continue;
        };
        if let Some(link) = read::<Link>(host, Scope::Shared, &key)? {
            if link.plan == plan {
                links.insert(item.to_string(), link);
            }
        }
    }
    Ok(links)
}

pub fn keep_link(host: &dyn Host, item: &str, link: &Link) -> Result<(), Error> {
    write(host, Scope::Shared, &format!("{ITEM}{item}"), link)
}

/// Takes the title and the description of encrypted items out of the shared
/// data, whichever plan their task is in.
pub fn forget_text(host: &dyn Host, encrypted: &BTreeSet<String>) -> Result<(), Error> {
    for item in encrypted {
        let Some(mut link) = read::<Link>(host, Scope::Shared, &format!("{ITEM}{item}"))? else {
            continue;
        };
        if !link.encrypted {
            link.encrypted = true;
            link.agreed.title.clear();
            link.agreed.description = None;
            keep_link(host, item, &link)?;
        }
    }
    Ok(())
}

/// Times are milliseconds since 1970.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub plan: String,
    #[serde(default)]
    pub plan_title: String,
    /// When Planner was last asked for everything.
    #[serde(default)]
    pub asked: u64,
    /// The project's state id that Planner knows.
    #[serde(default)]
    pub seen: String,
    /// A round that is not finished.
    #[serde(default)]
    pub round: Option<Round>,
    /// The item a task is being created for.
    #[serde(default)]
    pub creating: Option<String>,
    /// Items whose task says something else while nobody here knows what was
    /// agreed on, and since when.
    #[serde(default)]
    pub unsure: BTreeMap<String, u64>,
    #[serde(default)]
    pub rest: Option<Rest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Round {
    pub started: u64,
    /// The project's state id at the start.
    pub seen: String,
    /// The last item that was compared.
    pub after: Option<String>,
}

/// Until when nothing is tried, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rest {
    pub until: u64,
    pub error: Option<Error>,
}

impl State {
    /// The state for `plan`; another plan starts anew.
    pub fn load(host: &dyn Host, plan: &str) -> Result<State, Error> {
        let state = read::<State>(host, Scope::Local, STATE)?.filter(|state| state.plan == plan);
        Ok(state.unwrap_or_else(|| State {
            plan: plan.to_string(),
            ..State::default()
        }))
    }

    pub fn save(&self, host: &dyn Host) -> Result<(), Error> {
        write(host, Scope::Local, STATE, self)
    }
}

/// The Microsoft users by address, as far as they were looked up.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Users(pub BTreeMap<String, User>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: Option<String>,
    /// When it was looked up.
    pub at: u64,
}

impl Users {
    pub fn load(host: &dyn Host) -> Result<Users, Error> {
        Ok(read(host, Scope::Local, PEOPLE)?.unwrap_or_default())
    }

    pub fn save(&self, host: &dyn Host) -> Result<(), Error> {
        write(host, Scope::Local, PEOPLE, self)
    }
}

/// Another account may see another organisation, so what the last one saw and
/// what it was refused is forgotten.
pub fn forget_account(host: &dyn Host) -> Result<(), Error> {
    host.set_data(Scope::Local, PEOPLE, None)?;
    forget_rest(host)
}

/// What was in the way is gone, so the next look may begin at once.
pub fn forget_rest(host: &dyn Host) -> Result<(), Error> {
    if let Some(mut state) = read::<State>(host, Scope::Local, STATE)? {
        state.rest = None;
        state.save(host)?;
    }
    Ok(())
}

/// Unreadable data of this machine alone counts as none; it is found again.
fn read<T: DeserializeOwned>(host: &dyn Host, scope: Scope, key: &str) -> Result<Option<T>, Error> {
    let Some(text) = host.data(scope, key)? else {
        return Ok(None);
    };
    match serde_json::from_str(&text) {
        Ok(value) => Ok(Some(value)),
        Err(_) if scope == Scope::Local => Ok(None),
        Err(e) => Err(Error::Failed(format!(
            "what MS Planner remembers under {key:?} cannot be read: {e}"
        ))),
    }
}

fn write(host: &dyn Host, scope: Scope, key: &str, value: &impl Serialize) -> Result<(), Error> {
    let text = serde_json::to_string(value).map_err(|e| Error::Failed(e.to_string()))?;
    host.set_data(scope, key, Some(&text))
}
