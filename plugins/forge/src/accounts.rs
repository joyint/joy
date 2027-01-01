// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The accounts a person signed in with through Joy. What is no secret is in
//! `storage`; the first account of a server keeps its secrets under the plain
//! keys, every other one under keys that end with its id.

use joy_plugin_sdk::secrets::{self, ACCESS_TOKEN, EXPIRES_AT, REFRESH_TOKEN};
use joy_plugin_sdk::storage::{self, Scope};
use joy_plugin_sdk::Error;
use serde::{Deserialize, Serialize};

/// What the storage keys of accounts begin with; the server's address follows.
const ACCOUNTS: &str = "accounts ";
const LOCK_MS: u32 = 5_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// Never changes, unlike `login`. Until the server was asked it is empty or
    /// the login.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub login: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What the sign-in is allowed; empty when the server did not say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    /// The app registration the sign-in was made with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// The fingerprint of a refresh token the server has refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

impl Kept {
    pub fn is(&self, account: &str) -> bool {
        self.id == account || self.login.eq_ignore_ascii_case(account)
    }

    pub fn is_known(&self) -> bool {
        !self.id.is_empty() && self.id != self.login
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
    /// RFC 3339.
    pub expires_at: Option<String>,
}

/// The addresses somebody is signed in to through Joy.
pub fn addresses() -> Vec<String> {
    let keys = storage::keys(Scope::User).unwrap_or_default();
    keys.iter()
        .filter_map(|key| key.strip_prefix(ACCOUNTS))
        .map(str::to_string)
        .collect()
}

/// The accounts on one server. A sign-in whose account is not known yet has an
/// empty id.
pub fn kept(address: &str) -> Vec<Kept> {
    let listed = listed(address);
    if listed.is_empty() && matches!(tokens(address, None), Ok(Some(_))) {
        return vec![Kept::default()];
    }
    listed
}

fn listed(address: &str) -> Vec<Kept> {
    storage::get(Scope::User, &format!("{ACCOUNTS}{address}"))
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn list(address: &str, accounts: &[Kept]) -> Result<(), Error> {
    let text = serde_json::to_string(accounts).map_err(|e| Error::Failed(e.to_string()))?;
    let text = (!accounts.is_empty()).then_some(text);
    storage::set(
        Scope::User,
        &format!("{ACCOUNTS}{address}"),
        text.as_deref(),
    )
}

/// Changes what is known about one account.
pub fn update(address: &str, id: &str, change: impl FnOnce(&mut Kept)) -> Result<(), Error> {
    locked(address, || {
        let mut accounts = kept(address);
        let slot = slot(&accounts, id).map(str::to_string);
        let Some(account) = accounts.iter_mut().find(|account| account.id == id) else {
            return Ok(());
        };
        let before = account.clone();
        change(account);
        let after = account.clone();
        if after == before {
            return Ok(());
        }
        if slot.is_some() && after.id != before.id {
            move_tokens(address, slot.as_deref(), Some(&after.id))?;
        }
        list(address, &accounts)
    })
}

/// Where the secrets of one account are: `None` for the first one.
pub fn slot<'a>(accounts: &'a [Kept], id: &'a str) -> Option<&'a str> {
    match accounts.first() {
        Some(first) if first.id != id => Some(id),
        _ => None,
    }
}

fn key(name: &str, slot: Option<&str>) -> String {
    match slot {
        Some(id) => format!("{name} {id}"),
        None => name.to_string(),
    }
}

pub fn tokens(address: &str, slot: Option<&str>) -> Result<Option<Tokens>, Error> {
    let get = |name| secrets::get(secrets::Scope::User, address, &key(name, slot));
    let Some(access) = get(ACCESS_TOKEN)?.filter(|token| !token.is_empty()) else {
        return Ok(None);
    };
    Ok(Some(Tokens {
        access,
        refresh: get(REFRESH_TOKEN)?.filter(|token| !token.is_empty()),
        expires_at: get(EXPIRES_AT)?.filter(|at| !at.is_empty()),
    }))
}

/// Writes the refresh token first: the server may have replaced it, and then
/// the one before is worth nothing.
pub fn write(address: &str, slot: Option<&str>, tokens: &Tokens) -> Result<(), Error> {
    let set = |name, value: Option<&str>| {
        secrets::set(secrets::Scope::User, address, &key(name, slot), value)
    };
    set(REFRESH_TOKEN, tokens.refresh.as_deref())?;
    set(ACCESS_TOKEN, Some(&tokens.access))?;
    set(EXPIRES_AT, tokens.expires_at.as_deref())
}

fn remove(address: &str, slot: Option<&str>) -> Result<(), Error> {
    for name in [ACCESS_TOKEN, REFRESH_TOKEN, EXPIRES_AT] {
        secrets::set(secrets::Scope::User, address, &key(name, slot), None)?;
    }
    Ok(())
}

fn move_tokens(address: &str, from: Option<&str>, to: Option<&str>) -> Result<(), Error> {
    if let Some(tokens) = tokens(address, from)? {
        write(address, to, &tokens)?;
    }
    remove(address, from)
}

/// Keeps a new sign-in as the server's first account.
pub fn sign_in(address: &str, account: Kept, tokens: &Tokens) -> Result<(), Error> {
    locked(address, || {
        let mut accounts = listed(address);
        if let Some(at) = accounts
            .iter()
            .position(|known| !known.is_known() && known.is(&account.login))
        {
            if at > 0 {
                let old = accounts[at].id.clone();
                move_tokens(address, Some(&old), Some(&account.id))?;
            }
            accounts[at].id.clone_from(&account.id);
        }
        if let Some(first) = accounts.first().filter(|first| first.id != account.id) {
            if first.id.is_empty() {
                accounts.remove(0);
            } else {
                move_tokens(address, None, Some(&first.id))?;
            }
        }
        write(address, None, tokens)?;
        if slot(&accounts, &account.id).is_some()
            && accounts.iter().any(|known| known.id == account.id)
        {
            remove(address, Some(&account.id))?;
        }
        accounts.retain(|known| known.id != account.id);
        accounts.insert(0, account.clone());
        list(address, &accounts)
    })
}

/// Forgets one account. Answers its tokens, if there were any.
pub fn sign_out(address: &str, id: &str) -> Result<Option<Tokens>, Error> {
    locked(address, || {
        let mut accounts = kept(address);
        let slot = slot(&accounts, id).map(str::to_string);
        let tokens = tokens(address, slot.as_deref())?;
        remove(address, slot.as_deref())?;
        accounts.retain(|known| known.id != id);
        if let (None, Some(next)) = (&slot, accounts.first()) {
            move_tokens(address, Some(&next.id), None)?;
        }
        list(address, &accounts)?;
        Ok(tokens)
    })
}

fn locked<T>(address: &str, work: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    let key = format!("{ACCOUNTS}{address}");
    if !storage::lock(Scope::User, &key, LOCK_MS) {
        return Err(Error::Unreachable(
            "another process is changing the sign-ins right now".into(),
        ));
    }
    let done = work();
    storage::unlock(Scope::User, &key);
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, login: &str) -> Kept {
        Kept {
            id: id.into(),
            login: login.into(),
            ..Kept::default()
        }
    }

    #[test]
    fn the_first_account_has_the_plain_keys() {
        let accounts = [account("1", "anna"), account("2", "ben")];
        assert_eq!(key(ACCESS_TOKEN, slot(&accounts, "1")), "access-token");
        assert_eq!(key(ACCESS_TOKEN, slot(&accounts, "2")), "access-token 2");
        assert_eq!(key(ACCESS_TOKEN, slot(&[], "1")), "access-token");
    }

    #[test]
    fn an_account_is_named_by_its_id_or_its_login() {
        let anna = account("1", "Anna");
        assert!(anna.is("1") && anna.is("anna"));
        assert!(!anna.is("2"));
        assert!(anna.is_known());
        assert!(!account("anna", "anna").is_known() && !account("", "anna").is_known());
    }

    #[test]
    fn what_is_kept_reads_back() {
        let text = r#"[{"id":"1","login":"anna","scopes":["repo"]}]"#;
        let accounts: Vec<Kept> = serde_json::from_str(text).unwrap();
        assert_eq!(accounts[0].scopes, ["repo"]);
        assert_eq!(serde_json::to_string(&accounts).unwrap(), text);
    }
}
