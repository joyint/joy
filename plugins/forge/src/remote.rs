// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Questions about one Git remote.

use joy_plugin_sdk::remote::{Access, Account, Credential, MailAddress, Release};

use crate::accounts;
use crate::address::Place;
use crate::api::Api;
use crate::oauth;
use crate::pick::{self, pick, Held, Holder};
use crate::refused::{Answer, Refused, Why};
use crate::repositories::{asked, enough};
use crate::site::{Site, Target};
use crate::tools;
use crate::{Alias, Forge, Who};

/// What holds the sign-ins joy itself keeps.
pub const JOY: &str = "joy";

pub fn handles<F: Forge>(url: &str) -> bool {
    let Some(place) = Place::parse(url) else {
        return false;
    };
    if F::knows(&place.host) {
        return true;
    }
    let Ok(Target { site, .. }) = Target::of::<F>(url) else {
        return false;
    };
    let holds = |address: &str| Place::parse(address).is_some_and(|at| place.below(&at).is_some());
    site.listed
        || accounts::addresses().iter().any(|address| holds(address))
        || tools::logins::<F>()
            .iter()
            .any(|login| holds(&login.address))
        || F::runs_at(&site.api::<F>(None))
}

pub fn servers<F: Forge>() -> Vec<String> {
    let mut servers: Vec<String> = F::KNOWN.iter().map(|known| known.address.into()).collect();
    let signed_in = tools::logins::<F>().into_iter().map(|login| login.address);
    for address in accounts::addresses().into_iter().chain(signed_in) {
        if !servers.contains(&address) {
            servers.push(address);
        }
    }
    servers
}

pub fn accounts<F: Forge>(server: &str) -> Answer<Vec<Account>> {
    let Target { site, .. } = Target::of::<F>(server)?;
    let mut found: Vec<Account> = Vec::new();
    for kept in accounts::kept(&site.address) {
        let account = match kept.is_known() {
            true => Some(bare(&kept.id, &kept.login, kept.name)),
            false => asked_who::<F>(&site, Holder::Own(kept)).ok(),
        };
        found.extend(account.map(|account| held_by(account, JOY)));
    }
    for login in tools::logins_at::<F>(&site) {
        let account = match pick::remembered_id(&login) {
            Some(id) => bare(&id, &login.login, None),
            None => match asked_who::<F>(&site, Holder::Tool(login)) {
                Ok(account) => account,
                Err(_) => continue,
            },
        };
        if !found.iter().any(|known| known.id == account.id) {
            found.push(held_by(account, F::TOOL));
        }
    }
    Ok(found)
}

fn held_by(account: Account, holder: &str) -> Account {
    Account {
        held_by: Some(holder.to_string()),
        ..account
    }
}

fn bare(id: &str, login: &str, name: Option<String>) -> Account {
    Account {
        id: id.to_string(),
        login: login.to_string(),
        name,
        addresses: Vec::new(),
        held_by: None,
    }
}

pub fn asked_who<F: Forge>(site: &Site, holder: Holder) -> Answer<Account> {
    let held = pick::token_of::<F>(site, holder, false)?;
    let who = F::user(&site.api::<F>(Some(&held.token)))?;
    learn(site, &held, &who);
    Ok(who.account)
}

/// Corrects what is kept about an account after the server was asked.
fn learn(site: &Site, held: &Held, who: &Who) {
    match &held.holder {
        Holder::Own(kept) => {
            let _ = accounts::update(&site.address, &kept.id, |kept| {
                kept.id.clone_from(&who.account.id);
                kept.login.clone_from(&who.account.login);
                kept.name.clone_from(&who.account.name);
                if let Some(scopes) = &who.scopes {
                    kept.scopes.clone_from(scopes);
                }
            });
        }
        Holder::Tool(login) => pick::remember_id(login, &who.account.id),
        Holder::Env(_) => {}
    }
}

pub fn credential<F: Forge>(url: &str, access: Access, renew: bool) -> Answer<Credential> {
    let target = Target::of::<F>(url)?;
    let held = pick::<F>(&target, access, renew)?;
    Ok(Credential {
        username: F::USERNAME.to_string(),
        ttl_s: oauth::reuse_s(held.expires_at.as_deref()),
        proven: held.proven,
        secret: held.token,
    })
}

pub fn web_url<F: Forge>(url: &str) -> Option<String> {
    let target = Target::of::<F>(url).ok()?;
    Some(format!("{}/{}", target.site.address, target.path?))
}

/// The account that acts at `url`, as the server names it now.
pub fn account<F: Forge>(url: &str) -> Answer<Account> {
    let target = Target::of::<F>(url)?;
    let site = &target.site;
    let held = match pick::<F>(&target, Access::Read, false) {
        Err(refused) if matches!(refused.why, Why::NotFound | Why::Denied) => {
            pick::<F>(&target.server(), Access::Read, false)?
        }
        answer => answer?,
    };
    let (held, who) = match F::user(&site.api::<F>(Some(&held.token))) {
        Err(refused) if refused.why == Why::SignIn && matches!(held.holder, Holder::Own(_)) => {
            let held = pick::token_of::<F>(site, held.holder, true)?;
            let who = F::user(&site.api::<F>(Some(&held.token)))?;
            (held, who)
        }
        answer => (held, answer?),
    };
    learn(site, &held, &who);
    let addresses = match F::addresses(&site.api::<F>(Some(&held.token))) {
        Err(refused) if refused.passes() => return Err(refused),
        Err(_) => who.account.addresses,
        Ok(addresses) => together(addresses, who.account.addresses),
    };
    Ok(Account {
        addresses,
        ..who.account
    })
}

/// The listed addresses and those of the profile, each once.
fn together(mut listed: Vec<MailAddress>, profile: Vec<MailAddress>) -> Vec<MailAddress> {
    for address in profile {
        match listed
            .iter_mut()
            .find(|known| known.address.eq_ignore_ascii_case(&address.address))
        {
            Some(known) => known.primary |= address.primary,
            None => listed.push(address),
        }
    }
    listed
}

pub fn own_keys<F: Forge>(url: &str, member_keys: Vec<String>) -> Vec<String> {
    let Ok(Target { site, .. }) = Target::of::<F>(url) else {
        return Vec::new();
    };
    let Ok(account) = account::<F>(url) else {
        return Vec::new();
    };
    let host = Place::parse(&site.address).map(|place| place.host);
    member_keys
        .into_iter()
        .filter(|key| {
            owns(&account, key)
                || F::alias(key)
                    .zip(host.as_deref())
                    .is_some_and(|(alias, host)| hides(&account, &alias, host))
        })
        .collect()
}

fn owns(account: &Account, key: &str) -> bool {
    account
        .addresses
        .iter()
        .any(|known| known.verified && known.address.eq_ignore_ascii_case(key))
}

/// Whether the made-up address stands for this account on this server. The id
/// decides where the address has one.
fn hides(account: &Account, alias: &Alias, host: &str) -> bool {
    let of_this_server = host == alias.host || host.ends_with(&format!(".{}", alias.host));
    of_this_server
        && match &alias.id {
            Some(id) => *id == account.id,
            None => alias.login.eq_ignore_ascii_case(&account.login),
        }
}

pub fn publish<F: Forge>(url: &str, release: &Release) -> Answer<Option<String>> {
    let target = Target::of::<F>(url)?;
    let path = target.repository()?;
    asked::<F, _>(&target, Access::Release, |api: &Api, held| {
        let known = held.and_then(|held| held.holder.scopes());
        enough(&target.site, known, F::lacks_to_release)?;
        F::publish(api, path, release)
    })
    .map_err(|refused| Refused {
        message: format!("{} was not published: {}", release.tag, refused.message),
        ..refused
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Sample;

    fn anna() -> Account {
        let address = |address: &str, verified| MailAddress {
            address: address.into(),
            primary: verified,
            verified,
        };
        Account {
            addresses: vec![
                address("anna@example.com", true),
                address("other@example.com", false),
            ],
            ..bare("7", "anna", None)
        }
    }

    #[test]
    fn an_address_is_primary_when_the_list_or_the_profile_says_so() {
        let address = |address: &str, primary, verified| MailAddress {
            address: address.into(),
            primary,
            verified,
        };
        let listed = vec![
            address("anna@example.com", false, true),
            address("other@example.com", true, true),
        ];
        let profile = vec![
            address("Anna@Example.com", true, false),
            address("other@example.com", false, false),
            address("third@example.com", false, false),
        ];
        let all: Vec<_> = together(listed, profile)
            .into_iter()
            .map(|known| (known.address, known.primary, known.verified))
            .collect();
        assert_eq!(
            all,
            [
                ("anna@example.com".to_string(), true, true),
                ("other@example.com".to_string(), true, true),
                ("third@example.com".to_string(), false, false),
            ]
        );
    }

    #[test]
    fn only_a_verified_address_is_the_accounts_own() {
        assert!(owns(&anna(), "Anna@Example.com"));
        assert!(!owns(&anna(), "other@example.com"));
    }

    #[test]
    fn a_made_up_address_belongs_to_its_server_and_its_id() {
        let hidden =
            |address: &str, host: &str| hides(&anna(), &Sample::alias(address).unwrap(), host);
        let host = "forge.example.com";
        assert!(hidden("7+anna@hidden.forge.example.com", host));
        assert!(hidden("7+renamed@hidden.forge.example.com", host));
        assert!(!hidden("8+anna@hidden.forge.example.com", host));
        assert!(hidden("+anna@hidden.forge.example.com", host));
        assert!(!hidden("+ben@hidden.forge.example.com", host));
        assert!(hidden("7+anna@hidden.example.com", host));
        assert!(!hidden("7+anna@hidden.elsewhere.example", host));
    }
}
