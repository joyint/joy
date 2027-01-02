// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! GitLab, on gitlab.com and on a server of one's own.

#![deny(clippy::all)]

#[cfg(test)]
joy_test_env::isolate!();

use joy_plugin_forge::accounts::Tokens;
use joy_plugin_forge::api::{files, flag, id, text, Api};
use joy_plugin_forge::oauth::scopes;
use joy_plugin_forge::refused::{Answer, Refused, Why};
use joy_plugin_forge::site::{Known, Paths, Site};
use joy_plugin_forge::tools::{ask_helper, Login};
use joy_plugin_forge::{export_forge, Alias, Forge, NewRepository, Reach, Who};
use joy_plugin_sdk::http::{self, encode, Response};
use joy_plugin_sdk::remote::{Access, Account, MailAddress};
use joy_plugin_sdk::repositories::{Details, Repository};
use joy_plugin_sdk::texts::Texts;
use joy_plugin_sdk::{exec, texts, Error};
use serde_json::{json, Value};

const PAGE: usize = 100;
const TREE_PAGES: usize = 30;
const DEVELOPER: i64 = 30;
const MAINTAINER: i64 = 40;
const LIST: &str = "glab auth status --all";
const HELPER: &str = "glab auth credential-helper get";

struct GitLab;

impl Forge for GitLab {
    const ID: &'static str = "gitlab";
    const DISPLAY: &'static str = "GitLab";
    const HOSTS: &'static [&'static str] = &["gitlab.com", "*.gitlab.com"];
    const ENV: &'static [&'static str] = &["GITLAB_TOKEN"];
    const COMMANDS: &'static [&'static str] = &[LIST, HELPER];
    const TOOL: &'static str = "glab";
    const USERNAME: &'static str = "oauth2";
    const CLIENT_IDS: &'static [(&'static str, &'static str)] = &[(
        "https://gitlab.com",
        "299407d616bd7e050092e60b512a5e8e6c2d35bde91ae612f8e68e9b0dcef1dc",
    )];
    const KNOWN: &'static [Known] = &[Known {
        address: "https://gitlab.com",
        also: &["altssh.gitlab.com", "www.gitlab.com"],
    }];
    const PATHS: Paths = Paths {
        authorize: "/oauth/authorize",
        token: "/oauth/token",
        device: Some("/oauth/authorize_device"),
    };

    fn texts() -> &'static Texts {
        texts!()
    }

    fn scopes(access: Access) -> &'static str {
        match access {
            Access::Read => "read_api read_repository",
            Access::Write => "read_api write_repository",
            Access::Create | Access::Release => "api write_repository",
        }
    }

    fn knows(host: &str) -> bool {
        host == "gitlab.com" || host.ends_with(".gitlab.com")
    }

    fn api(address: &str) -> String {
        format!("{address}/api/v4")
    }

    fn runs_at(api: &Api) -> bool {
        api.request("GET", "/version")
            .send()
            .is_ok_and(|answer| answer.header("x-gitlab-meta").is_some())
    }

    fn refusal(site: &Site, response: &Response) -> Option<Refused> {
        let lacks = response.status == 403
            && (response
                .header("www-authenticate")
                .is_some_and(|value| value.contains("insufficient_scope"))
                || response.text().contains("insufficient_scope"));
        lacks.then(|| Refused::scope(&site.name, vec!["api".to_string()], Vec::new()))
    }

    fn alias(address: &str) -> Option<Alias> {
        let (local, domain) = address.trim().split_once('@')?;
        let domain = domain.to_ascii_lowercase();
        let host = domain.strip_prefix("users.noreply.")?;
        let (id, login) = local.split_once('-')?;
        let numbered = !id.is_empty() && id.chars().all(|c| c.is_ascii_digit());
        (numbered && !login.is_empty() && host != "github.com").then(|| Alias {
            login: login.to_string(),
            id: Some(id.to_string()),
            host: host.to_string(),
        })
    }

    fn tool_logins() -> Result<Vec<Login>, Error> {
        Ok(glab_logins(&exec::run(LIST, &[], None)?))
    }

    fn tool_token(login: &Login) -> Result<Option<String>, Error> {
        ask_helper(HELPER, login)
    }

    fn tool_sign_out(login: &Login) -> Option<String> {
        Some(format!("glab auth logout --hostname {}", login.host()))
    }

    fn user(api: &Api) -> Answer<Who> {
        who(&api.object("/user")?)
            .ok_or_else(|| Refused::new(Why::Failed, format!("{} named no account", api.site.name)))
    }

    fn addresses(api: &Api) -> Answer<Vec<MailAddress>> {
        Ok(api
            .list(&format!("/user/emails?per_page={PAGE}"))?
            .iter()
            .filter_map(|entry| {
                Some(MailAddress {
                    address: text(entry, "email")?,
                    primary: false,
                    verified: text(entry, "confirmed_at").is_some(),
                })
            })
            .collect())
    }

    fn revoke(site: &Site, client_id: &str, tokens: &Tokens) {
        let _ = http::post(format!("{}/oauth/revoke", site.address))
            .form(&[("client_id", client_id), ("token", &tokens.access)])
            .send();
    }

    fn reach(api: &Api, path: &str) -> Answer<Reach> {
        Ok(Reach {
            write: level(&api.object(&project(path))?) >= DEVELOPER,
        })
    }

    fn sees_private(api: &Api) -> bool {
        granted(api).is_some_and(|scopes| {
            scopes
                .iter()
                .any(|scope| scope == "api" || scope == "read_api")
        })
    }

    fn details(api: &Api, path: &str) -> Answer<Details> {
        let found = api.object(&format!("{}?statistics=true", project(path)))?;
        let branch = text(&found, "default_branch");
        let writable = match level(&found) {
            MAINTAINER.. => true,
            DEVELOPER.. => match &branch {
                Some(branch) => Self::protected(api, path)
                    .is_ok_and(|rules| !rules.iter().any(|rule| covers(rule, branch))),
                None => true,
            },
            _ => false,
        };
        Ok(Details {
            visible: true,
            writable,
            default_branch: branch,
            size_bytes: found
                .pointer("/statistics/repository_size")
                .and_then(Value::as_u64),
        })
    }

    fn file(api: &Api, path: &str, file: &str) -> Answer<String> {
        let path = format!(
            "{}/repository/files/{}/raw?ref=HEAD",
            project(path),
            encode(file)
        );
        Ok(api.get(&path)?.text())
    }

    fn files(api: &Api, path: &str) -> Answer<(Vec<String>, bool)> {
        let mut paths = Vec::new();
        for page in 1..=TREE_PAGES {
            let entries = api.list(&format!(
                "{}/repository/tree?recursive=true&ref=HEAD&per_page={PAGE}&page={page}",
                project(path)
            ))?;
            paths.extend(files(&entries));
            if entries.len() < PAGE {
                return Ok((paths, false));
            }
        }
        Ok((paths, true))
    }

    fn protected(api: &Api, path: &str) -> Answer<Vec<String>> {
        let rules = api.list(&format!(
            "{}/protected_branches?per_page={PAGE}",
            project(path)
        ))?;
        Ok(rules.iter().filter_map(|rule| text(rule, "name")).collect())
    }

    fn search(api: &Api, query: Option<&str>, page: u32) -> Answer<(Vec<Repository>, Option<u32>)> {
        let query = query.map(str::trim).filter(|query| !query.is_empty());
        let search = query
            .map(|query| format!("&search={}&search_namespaces=true", encode(query)))
            .unwrap_or_default();
        let listed = api.list(&format!(
            "/projects?membership=true&order_by=last_activity_at\
             &per_page={PAGE}&page={page}{search}"
        ))?;
        let next = (listed.len() >= PAGE).then_some(page + 1);
        Ok((listed.iter().filter_map(repository).collect(), next))
    }

    fn lacks_to_create(scopes: &[String], _: bool) -> Vec<String> {
        match scopes.iter().any(|scope| scope == "api") {
            true => Vec::new(),
            false => vec!["api".to_string()],
        }
    }

    fn create(api: &Api, new: &NewRepository) -> Answer<Repository> {
        let mut body = json!({
            "name": new.name,
            "path": new.name,
            "visibility": if new.private { "private" } else { "public" },
        });
        if let Some(owner) = new.owner {
            let namespace = api
                .object(&format!("/namespaces/{}", encode(owner)))
                .map_err(|refused| match refused.why {
                    Why::NotFound => Refused::new(
                        Why::NotFound,
                        format!("{} shows no group {owner}", api.site.name),
                    ),
                    _ => refused,
                })?;
            body["namespace_id"] = namespace["id"].clone();
        }
        let created = api.write("POST", "/projects", &body)?;
        repository(&created)
            .ok_or_else(|| Refused::new(Why::Failed, format!("{} named no project", api.site.name)))
    }
}

fn project(path: &str) -> String {
    format!("/projects/{}", encode(path))
}

fn who(user: &Value) -> Option<Who> {
    let primary = text(user, "email").map(|address| MailAddress {
        address,
        primary: true,
        verified: text(user, "confirmed_at").is_some(),
    });
    Some(Who {
        account: Account {
            id: id(user)?,
            login: text(user, "username")?,
            name: text(user, "name"),
            addresses: primary.into_iter().collect(),
            held_by: None,
        },
        scopes: None,
    })
}

/// What the token is allowed: a personal token and a sign-in are asked at
/// different places.
fn granted(api: &Api) -> Option<Vec<String>> {
    let personal = api.object("/personal_access_tokens/self").ok();
    let list = |answer: &Value, key: &str| match answer.get(key)? {
        Value::Array(scopes) => Some(
            scopes
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        ),
        Value::String(text) => Some(scopes(text)),
        _ => None,
    };
    personal
        .and_then(|answer| list(&answer, "scopes"))
        .or_else(|| {
            let url = format!("{}/oauth/token/info", api.site.address);
            let request = api.request_at("GET", &url, "application/json");
            let answer: Value = api.send(request).ok()?.json().ok()?;
            list(&answer, "scope")
        })
}

/// The account's role in a project, its own or through a group.
fn level(project: &Value) -> i64 {
    ["project_access", "group_access"]
        .iter()
        .filter_map(|access| {
            project
                .pointer(&format!("/permissions/{access}/access_level"))?
                .as_i64()
        })
        .max()
        .unwrap_or(0)
}

/// Whether a protection rule, a name or a pattern with `*`, covers a branch.
fn covers(rule: &str, branch: &str) -> bool {
    let mut parts = rule.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = branch.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        match rest.split_once(part) {
            Some((_, after)) => rest = after,
            None => return false,
        }
    }
    rest.ends_with(last)
}

fn repository(entry: &Value) -> Option<Repository> {
    Some(Repository {
        url: text(entry, "http_url_to_repo")?,
        title: text(entry, "path_with_namespace")?,
        description: text(entry, "description"),
        private: text(entry, "visibility").as_deref() != Some("public"),
        read_only: flag(entry, "/archived")
            || (entry.get("permissions").is_some() && level(entry) < DEVELOPER),
        default_branch: text(entry, "default_branch"),
    })
}

/// The accounts in the text of `glab auth status --all`.
fn glab_logins(answer: &str) -> Vec<Login> {
    answer
        .lines()
        .filter_map(|line| {
            let (_, rest) = line.split_once("Logged in to ")?;
            let (host, rest) = rest.split_once(" as ")?;
            let login = rest.split_whitespace().next()?;
            Login::new(host.trim(), login)
        })
        .collect()
}

export_forge!(GitLab);

#[cfg(test)]
mod tests {
    use super::*;
    use joy_plugin_sdk::plugin::Host;

    #[test]
    fn a_sign_in_asks_for_what_it_is_for() {
        assert_eq!(GitLab::scopes(Access::Read), "read_api read_repository");
        assert_eq!(GitLab::scopes(Access::Write), "read_api write_repository");
        assert_eq!(GitLab::scopes(Access::Create), "api write_repository");
        assert_eq!(GitLab::scopes(Access::Release), "api write_repository");
    }

    #[test]
    fn creating_needs_more_than_a_sign_in_to_write() {
        let lacks = |access| {
            let granted = joy_plugin_forge::oauth::scopes(GitLab::scopes(access));
            GitLab::lacks_to_create(&granted, false)
        };
        assert_eq!(lacks(Access::Write), ["api"]);
        assert!(lacks(Access::Create).is_empty());
    }

    #[test]
    fn the_public_server_is_a_right_by_name() {
        let hosts = joy_plugin_forge::manifest::describe::<GitLab>("1.0.0")
            .rights
            .hosts;
        let named = |host: &Host| matches!(host, Host::Name(name) if name == "gitlab.com");
        assert!(hosts.iter().any(named));
    }

    #[test]
    fn only_gitlab_itself_is_known_by_its_name() {
        assert!(GitLab::knows("gitlab.com") && GitLab::knows("altssh.gitlab.com"));
        assert!(!GitLab::knows("gitlab.com.evil.test") && !GitLab::knows("gitlab.example.com"));
    }

    #[test]
    fn a_made_up_address_names_the_login() {
        let alias = |address: &str| GitLab::alias(address).map(|alias| (alias.login, alias.id));
        assert_eq!(
            alias("7-anna-maria@users.noreply.gitlab.com"),
            Some(("anna-maria".to_string(), Some("7".to_string())))
        );
        for other in [
            "anna@users.noreply.gitlab.com",
            "anna-1@users.noreply.gitlab.com",
            "7-anna@users.noreply.github.com",
            "7-anna@example.com",
        ] {
            assert_eq!(alias(other), None, "{other}");
        }
    }

    #[test]
    fn glabs_accounts_are_read_from_its_lines() {
        let answer =
            "gitlab.com\n  \u{2713} Logged in to gitlab.com as anna (/home/anna/.config)\n\
                      \u{20} \u{2713} Git operations for gitlab.com configured.\n\
                      git.example.com\n  x git.example.com: api call failed\n";
        let logins = glab_logins(answer);
        assert_eq!(logins.len(), 1);
        assert_eq!(logins[0].address, "https://gitlab.com");
        assert_eq!(logins[0].login, "anna");
    }

    #[test]
    fn a_role_counts_from_the_project_or_its_group() {
        let project = json!({ "permissions": {
            "project_access": null,
            "group_access": { "access_level": 40 },
        }});
        assert_eq!(level(&project), 40);
        assert_eq!(level(&json!({})), 0);
    }

    #[test]
    fn a_rule_covers_its_branch_or_its_pattern() {
        assert!(covers("main", "main"));
        assert!(!covers("main", "maintenance"));
        assert!(covers("release/*", "release/1.0"));
        assert!(covers("*-stable", "1-stable"));
        assert!(covers("a*b*c", "a1b2c"));
        assert!(!covers("a*b*c", "a1c"));
        assert!(!covers("ab*ba", "aba"));
    }

    #[test]
    fn an_address_counts_once_it_was_confirmed() {
        let user = json!({ "id": 7, "username": "anna", "email": "anna@example.com",
            "confirmed_at": null });
        assert!(!who(&user).unwrap().account.addresses[0].verified);
        let user = json!({ "id": 7, "username": "anna", "email": "anna@example.com",
            "confirmed_at": "2026-01-01T00:00:00Z" });
        let account = who(&user).unwrap().account;
        assert!(account.addresses[0].verified && account.addresses[0].primary);
        assert_eq!(account.id, "7");
    }

    #[test]
    fn a_project_is_read_only_below_the_developers_role() {
        let project = |level: i64| {
            json!({ "http_url_to_repo": "https://gitlab.com/acme/api.git",
                "path_with_namespace": "acme/api", "visibility": "internal",
                "permissions": { "project_access": { "access_level": level } } })
        };
        assert!(repository(&project(20)).unwrap().read_only);
        let found = repository(&project(30)).unwrap();
        assert!(!found.read_only && found.private);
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
