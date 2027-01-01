// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Which token answers a question: joy's own sign-ins first, then a variable of
//! the environment, then the other tool. For a repository the first account
//! that reaches it is remembered.

use joy_plugin_sdk::context::{self, Presence};
use joy_plugin_sdk::remote::Access;
use joy_plugin_sdk::storage::{self, Scope};

use crate::accounts::{self, Kept, Tokens};
use crate::oauth::{self, Renewed};
use crate::refused::{Answer, Refused, Why};
use crate::site::{Site, Target};
use crate::tools::{self, Login};
use crate::{Forge, Reach};

const RENEW_MS: u32 = 10_000;
/// What the storage keys of remembered accounts begin with.
const REACHES: &str = "reaches ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holder {
    Own(Kept),
    Env(&'static str),
    Tool(Login),
}

/// A token and whose it is.
pub struct Held {
    pub holder: Holder,
    pub token: String,
    pub expires_at: Option<String>,
    /// The server accepted it for this question before.
    pub proven: bool,
}

impl Holder {
    /// What the account is remembered by.
    fn key(&self) -> String {
        match self {
            Holder::Own(account) => format!("own {}", account.id),
            Holder::Env(name) => format!("env {name}"),
            Holder::Tool(login) => format!("tool {}", login.login),
        }
    }

    /// What the token is allowed, where that is known without asking.
    pub fn scopes(&self) -> Option<&[String]> {
        match self {
            Holder::Own(account) if !account.scopes.is_empty() => Some(&account.scopes),
            _ => None,
        }
    }
}

/// The token for a question. `renew`: the server refused the last one.
pub fn pick<F: Forge>(target: &Target, access: Access, renew: bool) -> Answer<Held> {
    let site = &target.site;
    let chosen = context::current()
        .account
        .filter(|account| !account.is_empty());
    let Some(path) = target.path.as_deref() else {
        return first::<F>(site, chosen.as_deref(), renew);
    };
    let memory = format!("{REACHES}{} {}/{path}", level(access), site.address);
    let remembered = match &chosen {
        Some(_) => None,
        None => storage::get(Scope::User, &memory)
            .ok()
            .flatten()
            .and_then(|key| by_key::<F>(site, &key)),
    };
    let doubted = renew && remembered.is_none();
    if let Some(holder) = remembered {
        let answer = match renew {
            true => probe::<F>(site, holder, path, true),
            false => token_of::<F>(site, holder, false).map(|held| (held, None)),
        };
        match answer {
            Ok((held, None)) => {
                return Ok(Held {
                    proven: !renew,
                    ..held
                })
            }
            Ok((held, Some(reach))) if reach.write || access == Access::Read => return Ok(held),
            Err(refused) if refused.passes() => return Err(refused),
            _ => {
                let _ = storage::set(Scope::User, &memory, None);
            }
        }
    }

    let mut read_only = None;
    let mut worst = Refused::sign_in(&site.name);
    let groups: [fn(&Site) -> Vec<Holder>; 3] = [own, env::<F>, tool::<F>];
    for group in groups {
        for holder in group(site) {
            if chosen.as_deref().is_some_and(|chosen| !is(&holder, chosen)) {
                continue;
            }
            match probe::<F>(site, holder, path, doubted) {
                Ok((held, None)) => return Ok(held),
                Ok((held, Some(reach))) if reach.write || access == Access::Read => {
                    if chosen.is_none() {
                        let _ = storage::set(Scope::User, &memory, Some(&held.holder.key()));
                    }
                    return Ok(held);
                }
                Ok((held, Some(_))) => {
                    read_only.get_or_insert(held);
                }
                Err(refused) if refused.passes() => return Err(refused),
                Err(refused) => worst = worse(worst, refused),
            }
        }
    }
    read_only.ok_or(worst)
}

/// One account's token, and what it reaches; `None` when the server could not
/// be asked.
fn probe<F: Forge>(
    site: &Site,
    holder: Holder,
    path: &str,
    renew: bool,
) -> Answer<(Held, Option<Reach>)> {
    let mut held = token_of::<F>(site, holder, renew)?;
    let mut answer = F::reach(&site.api::<F>(Some(&held.token)), path);
    let refused_own = matches!(&answer, Err(refused) if refused.why == Why::SignIn)
        && matches!(held.holder, Holder::Own(_));
    if refused_own && !renew {
        held = token_of::<F>(site, held.holder, true)?;
        answer = F::reach(&site.api::<F>(Some(&held.token)), path);
    }
    match answer {
        Ok(reach) => {
            held.proven = true;
            Ok((held, Some(reach)))
        }
        Err(refused) if refused.passes() => Ok((held, None)),
        Err(refused) => Err(refused),
    }
}

fn first<F: Forge>(site: &Site, chosen: Option<&str>, renew: bool) -> Answer<Held> {
    let mut worst = Refused::sign_in(&site.name);
    let groups: [fn(&Site) -> Vec<Holder>; 3] = [own, env::<F>, tool::<F>];
    for group in groups {
        for holder in group(site) {
            if chosen.is_some_and(|chosen| !is(&holder, chosen)) {
                continue;
            }
            match token_of::<F>(site, holder, renew) {
                Ok(held) => return Ok(held),
                Err(refused) if refused.passes() => return Err(refused),
                Err(refused) => worst = worse(worst, refused),
            }
        }
    }
    Err(worst)
}

fn own(site: &Site) -> Vec<Holder> {
    accounts::kept(&site.address)
        .into_iter()
        .map(Holder::Own)
        .collect()
}

fn env<F: Forge>(site: &Site) -> Vec<Holder> {
    tools::from_env::<F>(site)
        .map(|(name, _)| Holder::Env(name))
        .into_iter()
        .collect()
}

fn tool<F: Forge>(site: &Site) -> Vec<Holder> {
    tools::logins_at::<F>(site)
        .into_iter()
        .map(Holder::Tool)
        .collect()
}

fn by_key<F: Forge>(site: &Site, key: &str) -> Option<Holder> {
    let all = match key.split_once(' ')?.0 {
        "own" => own(site),
        "env" => env::<F>(site),
        _ => tool::<F>(site),
    };
    all.into_iter().find(|holder| holder.key() == key)
}

/// Whether this is the account somebody chose, by its id or its login.
fn is(holder: &Holder, chosen: &str) -> bool {
    match holder {
        Holder::Own(account) => account.is(chosen),
        Holder::Env(_) => false,
        Holder::Tool(login) => {
            login.login.eq_ignore_ascii_case(chosen)
                || remembered_id(login).is_some_and(|id| id == chosen)
        }
    }
}

fn level(access: Access) -> &'static str {
    match access {
        Access::Read => "read",
        Access::Write | Access::Create | Access::Release => "write",
    }
}

/// The refusal that says more about what to do.
fn worse(one: Refused, other: Refused) -> Refused {
    let weight = |refused: &Refused| match refused.why {
        Why::Approval => 3,
        Why::Scope => 2,
        Why::SignIn => 0,
        _ => 1,
    };
    match weight(&other) > weight(&one) {
        true => other,
        false => one,
    }
}

const IDS: &str = "tool ";

/// Remembers the id behind a sign-in of the other tool.
pub fn remember_id(login: &Login, id: &str) {
    let key = format!("{IDS}{} {}", login.address, login.login);
    if remembered_id(login).as_deref() != Some(id) {
        let _ = storage::set(Scope::User, &key, Some(id));
    }
}

pub fn remembered_id(login: &Login) -> Option<String> {
    let key = format!("{IDS}{} {}", login.address, login.login);
    storage::get(Scope::User, &key).ok().flatten()
}

/// Forgets which account reaches what on a server.
pub fn forget(site: &Site) {
    let on_it = format!(" {}/", site.address);
    for key in storage::keys(Scope::User).unwrap_or_default() {
        if key.starts_with(REACHES) && key.contains(&on_it) {
            let _ = storage::set(Scope::User, &key, None);
        }
    }
}

/// The token of one holder, renewed where that is due.
pub fn token_of<F: Forge>(site: &Site, holder: Holder, renew: bool) -> Answer<Held> {
    let held = |holder, token, expires_at| Held {
        holder,
        token,
        expires_at,
        proven: false,
    };
    let gone = || Refused::sign_in(&site.name);
    match holder {
        Holder::Own(account) => {
            let tokens = own_tokens::<F>(site, &account, renew)?;
            Ok(held(Holder::Own(account), tokens.access, tokens.expires_at))
        }
        Holder::Env(name) => {
            let (_, token) = tools::from_env::<F>(site).ok_or_else(gone)?;
            accepted::<F>(site, &token, renew)?;
            Ok(held(Holder::Env(name), token, None))
        }
        Holder::Tool(login) => {
            let token = F::tool_token(&login)?.ok_or_else(gone)?;
            accepted::<F>(site, &token, renew)?;
            Ok(held(Holder::Tool(login), token, None))
        }
    }
}

/// A refused token nobody can renew may still be good: the server is asked.
fn accepted<F: Forge>(site: &Site, token: &str, doubted: bool) -> Answer<()> {
    match doubted {
        true => F::user(&site.api::<F>(Some(token))).map(drop),
        false => Ok(()),
    }
}

fn own_tokens<F: Forge>(site: &Site, account: &Kept, renew: bool) -> Answer<Tokens> {
    let gone = || Refused::sign_in(&site.name);
    let tokens = read(site, &account.id)?.ok_or_else(gone)?;
    if !renew && !oauth::ends_soon(&tokens) {
        return Ok(tokens);
    }
    let usable = !renew && !oauth::has_ended(&tokens);
    let may_renew = context::current().presence != Presence::Ai;
    match &tokens.refresh {
        Some(refresh) if may_renew && !spent(account, refresh) => {
            match renewed(site, account, &tokens, refresh) {
                Err(refused) if usable && refused.why != Why::SignIn => Ok(tokens),
                answer => answer,
            }
        }
        _ if usable => Ok(tokens),
        None if may_renew && renew && !oauth::has_ended(&tokens) => {
            accepted::<F>(site, &tokens.access, true)?;
            Ok(tokens)
        }
        _ => Err(Refused::new(
            Why::SignIn,
            format!("the sign-in to {} has ended", site.name),
        )),
    }
}

fn spent(account: &Kept, refresh: &str) -> bool {
    account.refused.as_deref() == Some(oauth::fingerprint(refresh).as_str())
}

fn read(site: &Site, id: &str) -> Answer<Option<Tokens>> {
    let accounts = accounts::kept(&site.address);
    Ok(accounts::tokens(
        &site.address,
        accounts::slot(&accounts, id),
    )?)
}

/// Spends the refresh token once, however many processes want a new token.
fn renewed(site: &Site, account: &Kept, old: &Tokens, refresh: &str) -> Answer<Tokens> {
    let key = format!("renew {} {}", site.address, account.id);
    if !storage::lock(Scope::User, &key, RENEW_MS) {
        return Err(Refused::new(
            Why::Busy,
            format!("another process is renewing the sign-in to {}", site.name),
        ));
    }
    let done = renew_alone(site, account, old, refresh);
    storage::unlock(Scope::User, &key);
    done
}

fn renew_alone(site: &Site, account: &Kept, old: &Tokens, refresh: &str) -> Answer<Tokens> {
    let gone = || Refused::sign_in(&site.name);
    let now = read(site, &account.id)?.ok_or_else(gone)?;
    if now.access != old.access && !oauth::ends_soon(&now) {
        return Ok(now);
    }
    let refresh = now.refresh.as_deref().unwrap_or(refresh);
    let client_id = account
        .client_id
        .as_deref()
        .or(site.client_id.as_deref())
        .ok_or_else(gone)?;
    match oauth::renew(site, client_id, refresh) {
        Renewed::Granted(grant) => {
            let accounts = accounts::kept(&site.address);
            let slot = accounts::slot(&accounts, &account.id);
            accounts::write(&site.address, slot, &grant.tokens)?;
            accounts::update(&site.address, &account.id, |kept| {
                kept.refused = None;
                if !grant.scopes.is_empty() {
                    kept.scopes = grant.scopes.clone();
                }
            })?;
            Ok(grant.tokens)
        }
        Renewed::Spent => {
            accounts::update(&site.address, &account.id, |kept| {
                kept.refused = Some(oauth::fingerprint(refresh));
            })?;
            Err(Refused::new(
                Why::SignIn,
                format!("{} no longer accepts the sign-in", site.name),
            ))
        }
        Renewed::Refused(refused) => Err(refused),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_refusal_that_helps_most_is_told() {
        let refused = |why| Refused::new(why, "x");
        let told = |one, other| worse(refused(one), refused(other)).why;
        assert_eq!(told(Why::SignIn, Why::NotFound), Why::NotFound);
        assert_eq!(told(Why::Approval, Why::NotFound), Why::Approval);
        assert_eq!(told(Why::NotFound, Why::Scope), Why::Scope);
    }

    #[test]
    fn accounts_are_remembered_apart_from_each_other() {
        let account = Kept {
            id: "1".into(),
            login: "anna".into(),
            ..Kept::default()
        };
        let login = Login::new("git.example.com", "anna").unwrap();
        assert_eq!(Holder::Own(account).key(), "own 1");
        assert_eq!(Holder::Env("A_TOKEN").key(), "env A_TOKEN");
        assert_eq!(Holder::Tool(login).key(), "tool anna");
    }

    #[test]
    fn what_a_token_is_allowed_is_known_or_not() {
        assert_eq!(Holder::Own(Kept::default()).scopes(), None);
        assert_eq!(Holder::Env("A_TOKEN").scopes(), None);
    }
}
