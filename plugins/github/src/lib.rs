// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! GitHub, on github.com and as an Enterprise Server.

#![deny(clippy::all)]

#[cfg(test)]
joy_test_env::isolate!();

use joy_plugin_forge::address::Place;
use joy_plugin_forge::api::{encode_path, files, flag, id, matches, text, Api};
use joy_plugin_forge::oauth::scopes;
use joy_plugin_forge::refused::{Answer, Refused, Why};
use joy_plugin_forge::site::{Known, Paths, Site};
use joy_plugin_forge::tools::Login;
use joy_plugin_forge::{export_forge, Alias, Forge, NewRepository, Reach, Who};
use joy_plugin_sdk::exec;
use joy_plugin_sdk::http::{encode, Response};
use joy_plugin_sdk::remote::{Access, Account, MailAddress, Release};
use joy_plugin_sdk::repositories::{Details, Repository};
use joy_plugin_sdk::texts::Texts;
use joy_plugin_sdk::{texts, Error};
use serde_json::{json, Value};

const PAGE: usize = 100;
const RAW: &str = "application/vnd.github.raw+json";
const LIST: &str = "gh auth status --json hosts";
const TOKEN: &str = "gh auth token --hostname <server> --user <account>";

struct GitHub;

impl Forge for GitHub {
    const ID: &'static str = "github";
    const DISPLAY: &'static str = "GitHub";
    const HOSTS: &'static [&'static str] = &["github.com", "*.github.com"];
    const ENV: &'static [&'static str] = &[
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_ENTERPRISE_TOKEN",
        "GITHUB_ENTERPRISE_TOKEN",
    ];
    const COMMANDS: &'static [&'static str] = &[LIST, TOKEN];
    const TOOL: &'static str = "gh";
    const USERNAME: &'static str = "x-access-token";
    const READS: Option<&'static str> = Some(
        "GitHub grants read and write in one scope, so this sign in asks for both. \
         joy never pushes without an explicit action.",
    );
    const CLIENT_IDS: &'static [(&'static str, &'static str)] =
        &[("https://github.com", "Ov23liNJt50pUmo28YPy")];
    const KNOWN: &'static [Known] = &[Known {
        address: "https://github.com",
        also: &["ssh.github.com", "www.github.com"],
    }];
    const PATHS: Paths = Paths {
        authorize: "/login/oauth/authorize",
        token: "/login/oauth/access_token",
        device: Some("/login/device/code"),
    };

    fn texts() -> &'static Texts {
        texts!()
    }

    fn scopes(_: Access) -> &'static str {
        "repo user:email"
    }

    fn env(host: &str) -> &'static [&'static str] {
        let (public, enterprise) = Self::ENV.split_at(2);
        match Self::knows(host) {
            true => public,
            false => enterprise,
        }
    }

    fn knows(host: &str) -> bool {
        host == "github.com" || host.ends_with(".github.com")
    }

    fn api(address: &str) -> String {
        let host = Place::parse(address).map(|place| place.host);
        match host {
            Some(host) if Self::knows(&host) => "https://api.github.com".to_string(),
            _ => format!("{address}/api/v3"),
        }
    }

    fn runs_at(api: &Api) -> bool {
        api.request("GET", "/meta").send().is_ok_and(|answer| {
            answer.header("x-github-request-id").is_some()
                || answer.header("x-github-enterprise-version").is_some()
        })
    }

    fn refusal(site: &Site, response: &Response) -> Option<Refused> {
        if response.status != 403 {
            return None;
        }
        if response.header("x-ratelimit-remaining") == Some("0")
            || response.header("retry-after").is_some()
        {
            return Some(Refused::too_many(&site.name));
        }
        if let Some(sso) = response.header("x-github-sso") {
            return Some(Refused {
                url: sso_page(sso),
                ..Refused::new(
                    Why::Approval,
                    format!(
                        "the organization on {} asks for a single sign-on",
                        site.name
                    ),
                )
            });
        }
        if response.text().contains("OAuth App access restrictions") {
            return Some(Refused::new(
                Why::Approval,
                "the organization has not approved Joy yet",
            ));
        }
        let have = scopes(response.header("x-oauth-scopes")?);
        let accepted = scopes(response.header("x-accepted-oauth-scopes")?);
        let lacks = !accepted.is_empty() && !accepted.iter().any(|scope| have.contains(scope));
        lacks.then(|| Refused::scope(&site.name, accepted, have))
    }

    fn authorize_with(login: Option<&str>, choose: Option<bool>) -> Vec<(&'static str, String)> {
        let login = login.filter(|login| login.chars().any(|c| !c.is_ascii_digit()));
        let choose = choose.unwrap_or(login.is_none());
        let login = login.map(|login| ("login", login.to_string()));
        let prompt = choose.then(|| ("prompt", "select_account".to_string()));
        login.into_iter().chain(prompt).collect()
    }

    fn alias(address: &str) -> Option<Alias> {
        let (local, domain) = address.trim().split_once('@')?;
        let domain = domain.to_ascii_lowercase();
        let host = domain.strip_prefix("users.noreply.")?;
        if local.is_empty() || host == "gitlab.com" {
            return None;
        }
        let (id, login) = match local.split_once('+') {
            Some((id, login)) => (Some(id), login),
            None => (None, local),
        };
        let numbered = id.is_none_or(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()));
        (numbered && !login.is_empty()).then(|| Alias {
            login: login.to_string(),
            id: id.map(str::to_string),
            host: host.to_string(),
        })
    }

    fn tool_logins() -> Result<Vec<Login>, Error> {
        Ok(gh_logins(&exec::run(LIST, &[], None)?))
    }

    fn tool_token(login: &Login) -> Result<Option<String>, Error> {
        let values = [
            ("server".to_string(), login.host()),
            ("account".to_string(), login.login.clone()),
        ];
        let token = exec::run(TOKEN, &values, None)?;
        let token = token.trim();
        Ok((!token.is_empty()).then(|| token.to_string()))
    }

    fn tool_sign_out(login: &Login) -> Option<String> {
        Some(format!(
            "gh auth logout --hostname {} --user {}",
            login.host(),
            login.login
        ))
    }

    fn user(api: &Api) -> Answer<Who> {
        let answer = api.get("/user")?;
        let scopes = answer.header("x-oauth-scopes").map(scopes);
        who(&answer.json()?, scopes).ok_or_else(|| nobody(api))
    }

    fn addresses(api: &Api) -> Answer<Vec<MailAddress>> {
        Ok(api
            .list(&format!("/user/emails?per_page={PAGE}"))?
            .iter()
            .filter_map(address)
            .collect())
    }

    fn reach(api: &Api, path: &str) -> Answer<Reach> {
        match api.object(&repo(path)) {
            Ok(repository) => Ok(Reach {
                write: flag(&repository, "/permissions/push"),
            }),
            Err(refused) => Err(walled(api, path, refused)),
        }
    }

    fn sees_private(api: &Api) -> bool {
        api.get("/user").is_ok_and(|answer| {
            answer
                .header("x-oauth-scopes")
                .is_none_or(|have| scopes(have).iter().any(|scope| scope == "repo"))
        })
    }

    fn details(api: &Api, path: &str) -> Answer<Details> {
        let repository = api.object(&repo(path))?;
        Ok(Details {
            visible: true,
            writable: flag(&repository, "/permissions/push"),
            default_branch: text(&repository, "default_branch"),
            size_bytes: kilobytes(&repository),
        })
    }

    fn file(api: &Api, path: &str, file: &str) -> Answer<String> {
        let url = format!(
            "{}{}/contents/{}",
            api.site.api,
            repo(path),
            encode_path(file)
        );
        Ok(api.send(api.request_at("GET", &url, RAW))?.text())
    }

    fn files(api: &Api, path: &str) -> Answer<(Vec<String>, bool)> {
        let answer = api.object(&format!("{}/git/trees/HEAD?recursive=1", repo(path)));
        let tree = answer.map_err(|refused| match refused.why {
            Why::Conflict => Refused {
                why: Why::NotFound,
                ..refused
            },
            _ => refused,
        })?;
        let entries = tree.get("tree").and_then(Value::as_array);
        let paths = entries.map(|entries| files(entries).collect());
        Ok((paths.unwrap_or_default(), flag(&tree, "/truncated")))
    }

    fn protected(api: &Api, path: &str) -> Answer<Vec<String>> {
        let branches = api.list(&format!(
            "{}/branches?protected=true&per_page={PAGE}",
            repo(path)
        ))?;
        Ok(branches
            .iter()
            .filter_map(|branch| text(branch, "name"))
            .collect())
    }

    fn search(api: &Api, query: Option<&str>, page: u32) -> Answer<(Vec<Repository>, Option<u32>)> {
        let listed = api.list(&format!(
            "/user/repos?per_page={PAGE}&page={page}&sort=updated\
             &affiliation=owner,collaborator,organization_member"
        ))?;
        let next = (listed.len() >= PAGE).then_some(page + 1);
        let found = listed
            .iter()
            .filter(|entry| matches(&text(entry, "full_name").unwrap_or_default(), query))
            .filter_map(repository)
            .collect();
        Ok((found, next))
    }

    fn lacks_to_create(scopes: &[String], private: bool) -> Vec<String> {
        let has = |name: &str| scopes.iter().any(|scope| scope == name);
        match private {
            _ if has("repo") => Vec::new(),
            false if has("public_repo") => Vec::new(),
            false => vec!["public_repo".to_string()],
            true => vec!["repo".to_string()],
        }
    }

    fn create(api: &Api, new: &NewRepository) -> Answer<Repository> {
        let path = match new.owner {
            Some(owner) => format!("/orgs/{}/repos", encode(owner)),
            None => "/user/repos".to_string(),
        };
        let body = json!({ "name": new.name, "private": new.private, "auto_init": false });
        let created = api
            .write("POST", &path, &body)
            .map_err(|refused| at_policy(api, new.owner, refused))?;
        repository(&created).ok_or_else(|| {
            Refused::new(
                Why::Failed,
                format!("{} named no repository", api.site.name),
            )
        })
    }

    fn lacks_to_release(scopes: &[String]) -> Vec<String> {
        match scopes.iter().any(|scope| scope == "repo") {
            true => Vec::new(),
            false => vec!["repo".to_string()],
        }
    }

    fn publish(api: &Api, path: &str, release: &Release) -> Answer<Option<String>> {
        let releases = format!("{}/releases", repo(path));
        let tagged = api.object(&format!("{releases}/tags/{}", encode(&release.tag)));
        let published = match tagged {
            Ok(existing) => match completed(&existing, &release.notes) {
                Some(notes) => {
                    let id = id(&existing).ok_or_else(|| {
                        Refused::new(Why::Failed, "GitHub named no release to update")
                    })?;
                    let body = json!({ "body": notes });
                    api.write("PATCH", &format!("{releases}/{id}"), &body)?
                }
                None => existing,
            },
            Err(refused) if refused.why == Why::NotFound => api.write(
                "POST",
                &releases,
                &json!({
                    "tag_name": release.tag,
                    "name": release.title,
                    "body": release.notes,
                }),
            )?,
            Err(refused) => return Err(refused),
        };
        Ok(text(&published, "html_url"))
    }
}

fn repo(path: &str) -> String {
    format!("/repos/{}", encode_path(path))
}

fn nobody(api: &Api) -> Refused {
    Refused::new(Why::Failed, format!("{} named no account", api.site.name))
}

fn who(user: &Value, scopes: Option<Vec<String>>) -> Option<Who> {
    let public = text(user, "email").map(|address| MailAddress {
        address,
        primary: false,
        verified: true,
    });
    Some(Who {
        account: Account {
            id: id(user)?,
            login: text(user, "login")?,
            name: text(user, "name"),
            addresses: public.into_iter().collect(),
            held_by: None,
        },
        scopes,
    })
}

fn address(entry: &Value) -> Option<MailAddress> {
    Some(MailAddress {
        address: text(entry, "email")?,
        primary: flag(entry, "/primary"),
        verified: flag(entry, "/verified"),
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

fn kilobytes(repository: &Value) -> Option<u64> {
    Some(repository.get("size")?.as_u64()? * 1024)
}

/// The notes an existing release still needs, `None` when it has them.
fn completed(existing: &Value, notes: &str) -> Option<String> {
    let has = text(existing, "body").unwrap_or_default();
    (!has.contains(notes.trim())).then(|| format!("{}\n\n{has}", notes.trim_end()))
}

/// GitHub answers 404 for a private repository of an organization that has not
/// approved Joy; only the organization itself says so.
fn walled(api: &Api, path: &str, refused: Refused) -> Refused {
    let owner = path.split('/').next();
    if refused.why == Why::NotFound && api.token.is_some() {
        let organization = owner.map(|owner| api.get(&format!("/orgs/{}", encode(owner))));
        return match organization {
            Some(Err(wall)) if wall.why == Why::Approval => at_policy(api, owner, wall),
            _ => refused,
        };
    }
    at_policy(api, owner, refused)
}

/// Adds the page where an owner approves Joy.
fn at_policy(api: &Api, owner: Option<&str>, refused: Refused) -> Refused {
    match (refused.why, &refused.url, owner) {
        (Why::Approval, None, Some(owner)) => Refused {
            url: Some(format!(
                "{}/organizations/{}/settings/oauth_application_policy",
                api.site.address,
                encode(owner)
            )),
            message: format!("{owner} has not approved Joy yet"),
            ..refused
        },
        _ => refused,
    }
}

/// The page in `required; url=https://...`.
fn sso_page(header: &str) -> Option<String> {
    let (_, url) = header.split_once("url=")?;
    let url = url.split([';', ' ']).next()?;
    url.starts_with("https://").then(|| url.to_string())
}

/// The accounts in the answer of `gh auth status --json hosts`, the active one
/// of each server first.
fn gh_logins(answer: &str) -> Vec<Login> {
    let Ok(answer) = serde_json::from_str::<Value>(answer) else {
        return Vec::new();
    };
    let Some(hosts) = answer.get("hosts").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut logins = Vec::new();
    for (host, accounts) in hosts {
        let mut accounts: Vec<&Value> = accounts.as_array().into_iter().flatten().collect();
        accounts.sort_by_key(|account| !flag(account, "/active"));
        logins.extend(
            accounts
                .iter()
                .filter_map(|account| Login::new(host, &text(account, "login")?)),
        );
    }
    logins
}

export_forge!(GitHub);

#[cfg(test)]
mod tests {
    use super::*;
    use joy_plugin_sdk::plugin::Host;

    #[test]
    fn a_sign_in_asks_for_what_it_is_for() {
        assert_eq!(GitHub::scopes(Access::Read), "repo user:email");
        assert_eq!(GitHub::scopes(Access::Write), "repo user:email");
        assert_eq!(GitHub::scopes(Access::Create), "repo user:email");
        assert_eq!(GitHub::scopes(Access::Release), "repo user:email");
    }

    #[test]
    fn a_sign_in_to_write_is_enough_to_create_and_to_publish() {
        let granted = joy_plugin_forge::oauth::scopes(GitHub::scopes(Access::Write));
        assert!(GitHub::lacks_to_create(&granted, true).is_empty());
        assert!(GitHub::lacks_to_release(&granted).is_empty());
        assert_eq!(
            GitHub::lacks_to_release(&["public_repo".to_string()]),
            ["repo"]
        );
    }

    #[test]
    fn the_public_server_is_a_right_by_name() {
        let hosts = joy_plugin_forge::manifest::describe::<GitHub>("1.0.0")
            .rights
            .hosts;
        let named = |host: &Host| matches!(host, Host::Name(name) if name == "github.com");
        assert!(hosts.iter().any(named));
    }

    #[test]
    fn a_token_variable_counts_only_for_its_own_kind_of_server() {
        assert_eq!(GitHub::env("github.com"), ["GH_TOKEN", "GITHUB_TOKEN"]);
        assert_eq!(
            GitHub::env("ghe.example.com"),
            ["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"]
        );
    }

    #[test]
    fn only_github_itself_is_known_by_its_name() {
        for host in ["github.com", "ssh.github.com", "acme.github.com"] {
            assert!(GitHub::knows(host), "{host}");
        }
        for host in ["github.com.evil.test", "notgithub.com", "git.example.com"] {
            assert!(!GitHub::knows(host), "{host}");
        }
    }

    #[test]
    fn the_api_has_its_own_host_only_on_github_itself() {
        assert_eq!(GitHub::api("https://github.com"), "https://api.github.com");
        assert_eq!(
            GitHub::api("https://git.example.com"),
            "https://git.example.com/api/v3"
        );
    }

    #[test]
    fn a_made_up_address_names_the_login() {
        let alias = |address: &str| GitHub::alias(address).map(|alias| (alias.login, alias.id));
        let anna = || "anna".to_string();
        assert_eq!(
            alias("7+anna@users.noreply.github.com"),
            Some((anna(), Some("7".into())))
        );
        assert_eq!(alias("anna@users.noreply.github.com"), Some((anna(), None)));
        assert_eq!(
            alias("7+anna@users.noreply.git.example.com"),
            Some((anna(), Some("7".into())))
        );
        for other in [
            "anna@example.com",
            "x+anna@users.noreply.github.com",
            "7+@users.noreply.github.com",
            "7-anna@users.noreply.gitlab.com",
        ] {
            assert_eq!(alias(other), None, "{other}");
        }
    }

    #[test]
    fn the_active_account_of_gh_comes_first() {
        let answer = r#"{"hosts":{"github.com":[
            {"state":"success","active":false,"host":"github.com","login":"ben"},
            {"state":"success","active":true,"host":"github.com","login":"anna"}],
            "git.example.com":[{"active":true,"login":"carl"}]}}"#;
        let logins = gh_logins(answer);
        let at = |address: &str| -> Vec<String> {
            logins
                .iter()
                .filter(|login| login.address == address)
                .map(|login| login.login.clone())
                .collect()
        };
        assert_eq!(at("https://github.com"), ["anna", "ben"]);
        assert_eq!(at("https://git.example.com"), ["carl"]);
        assert!(gh_logins("You are not logged in").is_empty());
    }

    #[test]
    fn creating_needs_a_scope_that_reaches_the_repository() {
        let lacks = |scopes: &[&str], private| {
            let scopes: Vec<String> = scopes.iter().map(ToString::to_string).collect();
            GitHub::lacks_to_create(&scopes, private)
        };
        assert!(lacks(&["repo"], true).is_empty());
        assert!(lacks(&["public_repo"], false).is_empty());
        assert_eq!(lacks(&["public_repo"], true), ["repo"]);
        assert_eq!(lacks(&["user:email"], false), ["public_repo"]);
    }

    #[test]
    fn an_existing_release_gets_the_notes_once() {
        let existing = json!({ "body": "Install it." });
        assert_eq!(
            completed(&existing, "New.\n").as_deref(),
            Some("New.\n\nInstall it.")
        );
        assert_eq!(
            completed(&json!({ "body": "New.\n\nMore" }), "New.\n"),
            None
        );
    }

    #[test]
    fn the_sign_on_page_is_read_from_its_header() {
        assert_eq!(
            sso_page("required; url=https://github.com/orgs/acme/sso?x=1").as_deref(),
            Some("https://github.com/orgs/acme/sso?x=1")
        );
        assert_eq!(sso_page("partial-results; organizations=1"), None);
    }

    #[test]
    fn a_sign_in_offers_the_account_or_lets_the_person_choose() {
        assert_eq!(
            GitHub::authorize_with(Some("anna"), None),
            [("login", "anna".to_string())]
        );
        for unknown in [None, Some("7")] {
            assert_eq!(
                GitHub::authorize_with(unknown, None),
                [("prompt", "select_account".to_string())]
            );
        }
    }

    #[test]
    fn the_offered_login_and_the_choice_of_accounts_are_independent() {
        let login = ("login", "anna".to_string());
        let prompt = ("prompt", "select_account".to_string());
        let with = GitHub::authorize_with;
        assert_eq!(
            with(Some("anna"), Some(true)),
            [login.clone(), prompt.clone()]
        );
        assert_eq!(with(Some("anna"), Some(false)), [login]);
        assert_eq!(with(None, Some(true)), [prompt]);
        assert!(with(None, Some(false)).is_empty());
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
