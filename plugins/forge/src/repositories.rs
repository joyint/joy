// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Repositories on a server. What everybody may see is read without a sign-in.

use joy_plugin_sdk::remote::Access;
use joy_plugin_sdk::repositories::{Details, Repository};

use crate::api::Api;
use crate::pick::{pick, Held};
use crate::refused::{Answer, Refused, Why};
use crate::site::{Site, Target};
use crate::{Forge, NewRepository};

/// Asks as the account that reaches the target, with a new token where the
/// server refuses the one at hand, and as nobody where nobody may read it. The
/// work gets the account it is done for.
pub(crate) fn asked<F: Forge, T>(
    target: &Target,
    access: Access,
    work: impl Fn(&Api, Option<&Held>) -> Answer<T>,
) -> Answer<T> {
    let site = &target.site;
    let as_holder = |held: &Held| work(&site.api::<F>(Some(&held.token)), Some(held));
    match pick::<F>(target, access, false) {
        Ok(held) => match as_holder(&held) {
            Err(refused) if refused.why == Why::SignIn => {
                as_holder(&pick::<F>(target, access, true)?)
            }
            answer => answer,
        },
        Err(refused) if access == Access::Read && target.path.is_some() => {
            work(&site.api::<F>(None), None).map_err(|anonymous| match anonymous.passes() {
                true => anonymous,
                false => refused,
            })
        }
        Err(refused) => Err(refused),
    }
}

pub fn inspect<F: Forge>(url: &str) -> Answer<Details> {
    let target = Target::of::<F>(url)?;
    let path = target.repository()?;
    match asked::<F, _>(&target, Access::Read, |api, _| F::details(api, path)) {
        Err(refused) if refused.why == Why::NotFound => {
            let sees_all = asked::<F, _>(&target.server(), Access::Read, |api, _| {
                Ok(F::sees_private(api))
            })?;
            match sees_all {
                true => Ok(Details {
                    visible: false,
                    writable: false,
                    default_branch: None,
                    size_bytes: None,
                }),
                false => Err(Refused::scope(&target.site.name, Vec::new(), Vec::new())),
            }
        }
        answer => answer,
    }
}

/// Runs `work`, and takes a missing thing in a repository that is there for an
/// empty answer.
fn within<F: Forge, T: Default>(
    target: &Target,
    work: impl Fn(&Api, &str) -> Answer<T>,
) -> Answer<T> {
    let path = target.repository()?;
    asked::<F, _>(target, Access::Read, |api, held| match work(api, path) {
        Err(refused) if refused.why == Why::NotFound => {
            if held.is_none() {
                F::details(api, path)?;
            }
            Ok(T::default())
        }
        answer => answer,
    })
}

pub fn read_file<F: Forge>(url: &str, file: &str) -> Answer<Option<String>> {
    let target = Target::of::<F>(url)?;
    within::<F, _>(&target, |api, path| F::file(api, path, file).map(Some))
}

pub fn list_files<F: Forge>(url: &str) -> Answer<(Vec<String>, bool)> {
    let target = Target::of::<F>(url)?;
    within::<F, _>(&target, F::files)
}

pub fn protected<F: Forge>(url: &str) -> Answer<Vec<String>> {
    let target = Target::of::<F>(url)?;
    let path = target.repository()?;
    asked::<F, _>(&target, Access::Read, |api, _| F::protected(api, path))
}

pub fn may_create<F: Forge>(server: &str) -> bool {
    let Ok(target) = Target::of::<F>(server) else {
        return false;
    };
    pick::<F>(&target.server(), Access::Create, false).is_ok_and(|held| {
        held.holder
            .scopes()
            .is_none_or(|scopes| F::lacks_to_create(scopes, false).is_empty())
    })
}

pub fn search<F: Forge>(
    server: &str,
    query: Option<&str>,
    page: Option<&str>,
) -> Answer<(Vec<Repository>, Option<String>)> {
    let target = Target::of::<F>(server)?.server();
    let page = match page {
        Some(page) => page
            .parse()
            .map_err(|_| Refused::new(Why::Invalid, format!("there is no page {page:?}")))?,
        None => 1,
    };
    let (found, next) = asked::<F, _>(&target, Access::Read, |api, _| F::search(api, query, page))?;
    Ok((found, next.map(|page| page.to_string())))
}

pub fn create<F: Forge>(
    server: &str,
    name: &str,
    owner: Option<&str>,
    private: bool,
) -> Answer<Repository> {
    let target = Target::of::<F>(server)?.server();
    asked::<F, _>(&target, Access::Create, |api, held| {
        let known = held.and_then(|held| held.holder.scopes());
        let lacks = |have: &[String]| F::lacks_to_create(have, private);
        enough(&target.site, known, lacks)?;
        let who = F::user(api)?;
        enough(&target.site, who.scopes.as_deref(), lacks)?;
        let owner = owner
            .map(str::trim)
            .filter(|owner| !owner.is_empty())
            .filter(|owner| !owner.eq_ignore_ascii_case(&who.account.login));
        F::create(
            api,
            &NewRepository {
                name,
                owner,
                private,
            },
        )
    })
}

/// Refuses without asking where the known scopes do not suffice.
pub(crate) fn enough(
    site: &Site,
    scopes: Option<&[String]>,
    lacks: impl Fn(&[String]) -> Vec<String>,
) -> Answer<()> {
    let Some(have) = scopes else {
        return Ok(());
    };
    let missing = lacks(have);
    match missing.is_empty() {
        true => Ok(()),
        false => Err(Refused::scope(&site.name, missing, have.to_vec())),
    }
}
