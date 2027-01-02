// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Gitea and Forgejo, on codeberg.org and on a server of one's own.

#![deny(clippy::all)]

#[cfg(test)]
joy_test_env::isolate!();

use joy_plugin_forge::api::{encode_path, files, flag, id, matches, text, Api};
use joy_plugin_forge::refused::{Answer, Refused, Why};
use joy_plugin_forge::site::{Known, Paths, Site};
use joy_plugin_forge::tools::{ask_helper, Login};
use joy_plugin_forge::{export_forge, Alias, Forge, NewRepository, Reach, Who};
use joy_plugin_sdk::http::{encode, Response};
use joy_plugin_sdk::remote::{Access, Account, MailAddress};
use joy_plugin_sdk::repositories::{Details, Repository};
use joy_plugin_sdk::texts::Texts;
use joy_plugin_sdk::{exec, texts, Error};
use serde_json::{json, Value};

const PAGE: usize = 50;
const TREE_PAGE: usize = 1000;
const TREE_PAGES: usize = 5;
const LIST: &str = "tea logins list --output json";
const HELPER: &str = "tea login helper get";

struct Gitea;

impl Forge for Gitea {
    const ID: &'static str = "gitea";
    const DISPLAY: &'static str = "Gitea";
    const HOSTS: &'static [&'static str] = &["codeberg.org"];
    const ENV: &'static [&'static str] = &["GITEA_TOKEN"];
    const COMMANDS: &'static [&'static str] = &[LIST, HELPER];
    const TOOL: &'static str = "tea";
    const USERNAME: &'static str = "oauth2";
    const CLIENT_IDS: &'static [(&'static str, &'static str)] = &[(
        "https://codeberg.org",
        "9cf771c7-6d91-459b-8947-05d45ec3637b",
    )];
    const KNOWN: &'static [Known] = &[Known {
        address: "https://codeberg.org",
        also: &[],
    }];
    const PATHS: Paths = Paths {
        authorize: "/login/oauth/authorize",
        token: "/login/oauth/access_token",
        device: None,
    };

    fn texts() -> &'static Texts {
        texts!()
    }

    fn scopes(access: Access) -> &'static str {
        match access {
            Access::Read => "read:user read:repository",
            Access::Write | Access::Release => "read:user write:repository",
            Access::Create => "write:user write:repository",
        }
    }

    fn knows(host: &str) -> bool {
        host == "codeberg.org"
    }

    fn api(address: &str) -> String {
        format!("{address}/api/v1")
    }

    fn runs_at(api: &Api) -> bool {
        api.request("GET", "/version").send().is_ok_and(|answer| {
            answer.is_ok()
                && answer.header("x-gitlab-meta").is_none()
                && answer
                    .json::<Value>()
                    .is_ok_and(|body| text(&body, "version").is_some())
        })
    }

    fn refusal(site: &Site, response: &Response) -> Option<Refused> {
        if response.status != 403 {
            return None;
        }
        let said = response.text();
        let needed = scope_list(&said, "required=")?;
        let have = scope_list(&said, "token scope=").unwrap_or_default();
        Some(Refused::scope(&site.name, needed, have))
    }

    fn check_scopes(scopes: &str) -> Result<(), String> {
        match scopes.contains(':') {
            true => Ok(()),
            false => Err(
                "name at least one scope such as read:repository; without one the sign-in \
                 would be allowed everything"
                    .to_string(),
            ),
        }
    }

    fn alias(address: &str) -> Option<Alias> {
        let (login, domain) = address.trim().split_once('@')?;
        let domain = domain.to_ascii_lowercase();
        let host = domain.strip_prefix("noreply.")?;
        (!login.is_empty() && host.contains('.')).then(|| Alias {
            login: login.to_string(),
            id: None,
            host: host.to_string(),
        })
    }

    fn tool_logins() -> Result<Vec<Login>, Error> {
        Ok(tea_logins(&exec::run(LIST, &[], None)?))
    }

    fn tool_token(login: &Login) -> Result<Option<String>, Error> {
        ask_helper(HELPER, login)
    }

    fn tool_sign_out(login: &Login) -> Option<String> {
        let name = login.name.as_deref()?;
        Some(match name.contains(char::is_whitespace) {
            true => format!("tea logins delete \"{name}\""),
            false => format!("tea logins delete {name}"),
        })
    }

    fn user(api: &Api) -> Answer<Who> {
        who(&api.object("/user")?)
            .ok_or_else(|| Refused::new(Why::Failed, format!("{} named no account", api.site.name)))
    }

    fn addresses(api: &Api) -> Answer<Vec<MailAddress>> {
        Ok(api
            .list("/user/emails")?
            .iter()
            .filter_map(|entry| {
                Some(MailAddress {
                    address: text(entry, "email")?,
                    primary: flag(entry, "/primary"),
                    verified: flag(entry, "/verified"),
                })
            })
            .collect())
    }

    fn reach(api: &Api, path: &str) -> Answer<Reach> {
        Ok(Reach {
            write: flag(&api.object(&repo(path))?, "/permissions/push"),
        })
    }

    fn sees_private(_: &Api) -> bool {
        true
    }

    fn details(api: &Api, path: &str) -> Answer<Details> {
        let repository = api.object(&repo(path))?;
        Ok(Details {
            visible: true,
            writable: flag(&repository, "/permissions/push"),
            default_branch: text(&repository, "default_branch"),
            size_bytes: repository
                .get("size")
                .and_then(Value::as_u64)
                .map(|kilobytes| kilobytes * 1024),
        })
    }

    fn file(api: &Api, path: &str, file: &str) -> Answer<String> {
        Ok(api
            .get(&format!("{}/raw/{}", repo(path), encode_path(file)))?
            .text())
    }

    fn files(api: &Api, path: &str) -> Answer<(Vec<String>, bool)> {
        let mut paths = Vec::new();
        for page in 1..=TREE_PAGES {
            let answer = api.object(&format!(
                "{}/git/trees/HEAD?recursive=true&per_page={TREE_PAGE}&page={page}",
                repo(path)
            ));
            let tree = answer.map_err(|refused| match refused.why {
                Why::Conflict => Refused {
                    why: Why::NotFound,
                    ..refused
                },
                _ => refused,
            })?;
            if let Some(entries) = tree.get("tree").and_then(Value::as_array) {
                paths.extend(files(entries));
            }
            if !flag(&tree, "/truncated") {
                return Ok((paths, false));
            }
        }
        Ok((paths, true))
    }

    fn protected(api: &Api, path: &str) -> Answer<Vec<String>> {
        let rules = api.list(&format!("{}/branch_protections", repo(path)))?;
        Ok(rules
            .iter()
            .filter_map(|rule| text(rule, "rule_name").or_else(|| text(rule, "branch_name")))
            .collect())
    }

    fn search(api: &Api, query: Option<&str>, page: u32) -> Answer<(Vec<Repository>, Option<u32>)> {
        let listed = api.list(&format!("/user/repos?limit={PAGE}&page={page}"))?;
        let next = (listed.len() >= PAGE).then_some(page + 1);
        let found = listed
            .iter()
            .filter(|entry| matches(&text(entry, "full_name").unwrap_or_default(), query))
            .filter_map(repository)
            .collect();
        Ok((found, next))
    }

    fn lacks_to_create(scopes: &[String], _: bool) -> Vec<String> {
        let has = |name: &str| scopes.iter().any(|scope| scope == name || scope == "all");
        ["write:user", "write:repository"]
            .iter()
            .filter(|needed| !has(needed))
            .map(ToString::to_string)
            .collect()
    }

    fn create(api: &Api, new: &NewRepository) -> Answer<Repository> {
        let path = match new.owner {
            Some(owner) => format!("/orgs/{}/repos", encode(owner)),
            None => "/user/repos".to_string(),
        };
        let body = json!({ "name": new.name, "private": new.private, "auto_init": false });
        repository(&api.write("POST", &path, &body)?).ok_or_else(|| {
            Refused::new(
                Why::Failed,
                format!("{} named no repository", api.site.name),
            )
        })
    }
}

fn repo(path: &str) -> String {
    format!("/repos/{}", encode_path(path))
}

fn who(user: &Value) -> Option<Who> {
    let profile = text(user, "email").map(|address| MailAddress {
        address,
        primary: false,
        verified: false,
    });
    Some(Who {
        account: Account {
            id: id(user)?,
            login: text(user, "login")?,
            name: text(user, "full_name"),
            addresses: profile.into_iter().collect(),
            held_by: None,
        },
        scopes: None,
    })
}

fn repository(entry: &Value) -> Option<Repository> {
    Some(Repository {
        url: text(entry, "clone_url")?,
        title: text(entry, "full_name")?,
        description: text(entry, "description"),
        private: flag(entry, "/private"),
        read_only: flag(entry, "/archived") || !flag(entry, "/permissions/push"),
        default_branch: text(entry, "default_branch"),
    })
}

/// One of the lists in `required=[a,b], token scope=c`.
fn scope_list(said: &str, key: &str) -> Option<Vec<String>> {
    let (_, rest) = said.split_once(key)?;
    let list = match rest.strip_prefix('[') {
        Some(rest) => rest.split(']').next()?,
        None => rest.split(['"', '}', '\n']).next()?,
    };
    let scopes: Vec<String> = list
        .split(',')
        .map(|scope| scope.trim().trim_end_matches(['.', ';']))
        .filter(|scope| !scope.is_empty() && !scope.contains(' '))
        .map(str::to_string)
        .collect();
    (!scopes.is_empty()).then_some(scopes)
}

/// The accounts in the answer of `tea logins list --output json`.
fn tea_logins(answer: &str) -> Vec<Login> {
    let logins: Vec<Value> = serde_json::from_str(answer).unwrap_or_default();
    let find = |login: &Value, name: &str| {
        login
            .as_object()?
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))?
            .1
            .as_str()
            .map(str::to_string)
    };
    logins
        .iter()
        .filter_map(|login| {
            let found = Login::new(&find(login, "url")?, &find(login, "user")?)?;
            Some(found.named(find(login, "name")))
        })
        .collect()
}

export_forge!(Gitea);

#[cfg(test)]
mod tests {
    use super::*;
    use joy_plugin_sdk::plugin::Host;

    #[test]
    fn a_sign_in_asks_for_what_it_is_for() {
        assert_eq!(Gitea::scopes(Access::Read), "read:user read:repository");
        assert_eq!(Gitea::scopes(Access::Write), "read:user write:repository");
        assert_eq!(Gitea::scopes(Access::Create), "write:user write:repository");
        assert_eq!(Gitea::scopes(Access::Release), "read:user write:repository");
    }

    #[test]
    fn the_address_of_the_profile_is_neither_primary_nor_verified() {
        let addresses = |user: Value| who(&user).unwrap().account.addresses;
        let named = addresses(json!({ "id": 7, "login": "anna", "email": "anna@example.com" }));
        assert_eq!(named.len(), 1);
        assert_eq!(named[0].address, "anna@example.com");
        assert!(!named[0].primary && !named[0].verified);
        assert!(addresses(json!({ "id": 7, "login": "anna" })).is_empty());
    }

    #[test]
    fn creating_needs_more_than_a_sign_in_to_write() {
        let lacks = |access| {
            let granted = joy_plugin_forge::oauth::scopes(Gitea::scopes(access));
            Gitea::lacks_to_create(&granted, false)
        };
        assert_eq!(lacks(Access::Write), ["write:user"]);
        assert!(lacks(Access::Create).is_empty());
    }

    #[test]
    fn the_public_server_is_a_right_by_name() {
        let hosts = joy_plugin_forge::manifest::describe::<Gitea>("1.0.0")
            .rights
            .hosts;
        let named = |host: &Host| matches!(host, Host::Name(name) if name == "codeberg.org");
        assert!(hosts.iter().any(named));
    }

    #[test]
    fn a_made_up_address_names_the_login() {
        let login = |address: &str| Gitea::alias(address).map(|alias| alias.login);
        assert_eq!(login("anna@noreply.codeberg.org").as_deref(), Some("anna"));
        assert_eq!(login("anna@users.noreply.github.com"), None);
        assert_eq!(login("anna@noreply.localhost"), None);
        assert_eq!(login("anna@example.com"), None);
    }

    #[test]
    fn a_refusal_names_what_is_missing_and_what_is_there() {
        let said = r#"{"message":"token does not have at least one of required scope(s), required=[write:user,write:repository], token scope=read:user"}"#;
        assert_eq!(
            scope_list(said, "required=").unwrap(),
            ["write:user", "write:repository"]
        );
        assert_eq!(scope_list(said, "token scope=").unwrap(), ["read:user"]);
        assert_eq!(scope_list("forbidden", "required="), None);
    }

    #[test]
    fn teas_accounts_are_read_whatever_the_case_of_the_names() {
        let answer = r#"[{"name":"work","url":"https://git.example.com/","user":"anna"},
            {"Name":"home","URL":"https://codeberg.org","User":"anna2"},
            {"name":"broken","url":"","user":"x"}]"#;
        let logins: Vec<(String, String)> = tea_logins(answer)
            .into_iter()
            .map(|login| (login.address, login.login))
            .collect();
        assert_eq!(
            logins,
            [
                ("https://git.example.com".into(), "anna".into()),
                ("https://codeberg.org".into(), "anna2".into()),
            ]
        );
        let sign_out = |answer: &str| Gitea::tool_sign_out(&tea_logins(answer)[0]);
        assert_eq!(sign_out(answer).as_deref(), Some("tea logins delete work"));
        let unnamed = r#"[{"url":"https://git.example.com","user":"anna"}]"#;
        assert_eq!(sign_out(unnamed), None);
        assert!(tea_logins("no logins").is_empty());
    }

    #[test]
    fn scopes_have_to_name_what_they_open() {
        assert!(Gitea::check_scopes("read:user write:repository").is_ok());
        assert!(Gitea::check_scopes("openid email").is_err());
    }

    #[test]
    fn creating_needs_both_scopes() {
        let scopes =
            |list: &[&str]| -> Vec<String> { list.iter().map(ToString::to_string).collect() };
        assert!(Gitea::lacks_to_create(&scopes(&["all"]), true).is_empty());
        assert_eq!(
            Gitea::lacks_to_create(&scopes(&["write:repository"]), true),
            ["write:user"]
        );
    }

    #[test]
    fn the_texts_are_complete_in_every_language() {
        for texts in [
            include_str!("../texts.json"),
            include_str!("../texts.de.json"),
        ] {
            assert_eq!(texts::differences::<Exported>(texts, &[]), [""; 0]);
        }
    }

    #[test]
    fn the_readmes_list_the_settings_with_their_kind() {
        let readmes = [
            (include_str!("../README.md"), false),
            (include_str!("../README.de.md"), true),
        ];
        for (readme, german) in readmes {
            assert_eq!(
                texts::table_differences::<Exported>(readme, german),
                [""; 0]
            );
            assert_eq!(
                texts::operators_chapter_differences(readme, german),
                [""; 0]
            );
        }
    }
}
