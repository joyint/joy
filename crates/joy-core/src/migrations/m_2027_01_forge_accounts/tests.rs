// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use super::*;
use std::cell::{Cell, RefCell};

type Entries = RefCell<BTreeMap<String, String>>;

/// The credentials of a machine; `full` refuses every write, and a `silent`
/// keychain answers nothing.
#[derive(Default)]
struct Stores {
    entries: Entries,
    full: Cell<bool>,
    old: Entries,
    silent: Cell<bool>,
}

impl Stores {
    /// What joy 0.25 left in the keychain.
    fn with(entries: &[(&str, &str, Value)]) -> Stores {
        let machine = Stores::default();
        for (service, user, value) in entries {
            let name = format!("{service} {user}");
            machine.old.borrow_mut().insert(name, value.to_string());
        }
        machine
    }

    fn answer(&self) -> Result<(), Error> {
        match self.silent.get() {
            true => Err(Error::Unavailable("nobody answers".into())),
            false => Ok(()),
        }
    }
}

impl Secrets for Stores {
    fn get(&self, plugin: &str, address: &str, key: &str) -> Result<Option<String>, Error> {
        let name = format!("{plugin} {address} {key}");
        Ok(self.entries.borrow().get(&name).cloned())
    }

    fn set(&self, plugin: &str, address: &str, key: &str, value: &str) -> Result<(), Error> {
        if self.full.get() {
            return Err(Error::Unavailable("no room".into()));
        }
        let name = format!("{plugin} {address} {key}");
        self.entries.borrow_mut().insert(name, value.to_string());
        Ok(())
    }

    fn old(&self, service: &str, user: &str) -> Result<Option<String>, Error> {
        self.answer()?;
        Ok(self.old.borrow().get(&format!("{service} {user}")).cloned())
    }

    fn remove_old(&self, service: &str, user: &str) -> Result<(), Error> {
        self.answer()?;
        self.old.borrow_mut().remove(&format!("{service} {user}"));
        Ok(())
    }
}

/// An empty home; answers joy's config directory in it.
fn home() -> (tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", home.path());
    std::env::set_var("XDG_CONFIG_HOME", home.path().join("config"));
    std::env::set_var("XDG_STATE_HOME", home.path().join("state"));
    std::env::set_var("APPDATA", home.path().join("config"));
    let config = home.path().join("config/joy");
    std::fs::create_dir_all(&config).unwrap();
    (home, config)
}

/// What joy 0.25 notes when it contacts a forge.
fn contacted(hosts: &[&str]) {
    let dir = crate::auth::session::app_state_dir().unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let hosts: Map<String, Value> = hosts
        .iter()
        .map(|host| (host.to_string(), Value::Null))
        .collect();
    let text = serde_json::json!({ "hosts": hosts }).to_string();
    std::fs::write(dir.join("forge-state.json"), text).unwrap();
}

fn accounts(plugin: &str, address: &str) -> Vec<Kept> {
    let data = PluginFiles::new(plugin).unwrap().local_data(None).unwrap();
    data.get(&format!("accounts {address}"))
        .map(|text| serde_json::from_str(text).unwrap())
        .unwrap_or_default()
}

fn record(token: &str, login: &str, id: &str) -> Value {
    serde_json::json!({
        "token": token,
        "login": login,
        "user_id": id,
        "scopes": "repo workflow",
        "expires_at": "2027-01-01T08:00:00Z",
        "refresh_token": format!("{token}-refresh"),
        "client_id": "app",
        "refused_reason": "expired",
    })
}

#[test]
fn the_accounts_of_the_token_file_stay_signed_in() {
    let (_home, config) = home();
    let file = config.join("forge-tokens.json");
    let old = serde_json::json!({"hosts": {
        "github.com": {
            "ada": record("gho_1", "ada", "7"),
            "grace": record("gho_2", "grace", "8"),
        },
        "git.example.com": {"": {"token": "glpat-3"}},
    }});
    std::fs::write(&file, old.to_string()).unwrap();
    let new = Stores::default();

    take_over_once(&new).unwrap();

    let github = accounts("github", "https://github.com");
    assert_eq!(
        github
            .iter()
            .map(|kept| (kept.id.as_str(), kept.login.as_str()))
            .collect::<Vec<_>>(),
        [("7", "ada"), ("8", "grace")]
    );
    assert_eq!(github[0].scopes, ["repo", "workflow"]);
    assert_eq!(github[0].client_id.as_deref(), Some("app"));
    assert!(github[0].other.is_empty(), "no refusal is carried over");
    let get = |plugin, address, key| new.get(plugin, address, key).unwrap();
    let github = "https://github.com";
    assert_eq!(
        get("github", github, "access-token").as_deref(),
        Some("gho_1")
    );
    assert_eq!(
        get("github", github, "refresh-token 8").as_deref(),
        Some("gho_2-refresh")
    );
    assert_eq!(
        get("github", github, "expires-at").as_deref(),
        Some("2027-01-01T08:00:00Z")
    );
    assert_eq!(
        get("gitlab", "https://git.example.com", "access-token").as_deref(),
        Some("glpat-3")
    );
    let left = serde_json::json!({"hosts": {
        "git.example.com": {"": {"token": "glpat-3"}},
    }});
    assert_eq!(read_document(&file).unwrap(), left, "nobody else renews it");
}

#[test]
fn nothing_is_removed_before_it_was_written() {
    let (_home, config) = home();
    contacted(&["github.com"]);
    let file = config.join("forge-tokens.json");
    let old = serde_json::json!({"hosts": {"github.com": {"ada": record("gho_1", "ada", "7")}}});
    std::fs::write(&file, old.to_string()).unwrap();
    let new = Stores::with(&[(SERVICE, "gitlab.com", record("t", "ada", "3"))]);
    new.full.set(true);

    take_over_once(&new).unwrap();

    assert_eq!(read_document(&file).unwrap(), old);
    assert!(new.old(SERVICE, "gitlab.com").unwrap().is_some());
    assert!(accounts("github", "https://github.com").is_empty());
}

#[test]
fn the_accounts_of_the_keychain_stay_signed_in() {
    let (_home, _config) = home();
    contacted(&["git.example.com"]);
    let new = Stores::with(&[
        (INDEX, "github.com", serde_json::json!(["ada", "grace"])),
        (SERVICE, "github.com|ada", record("gho_1", "ada", "7")),
        (SERVICE, "github.com|grace", record("gho_2", "grace", "8")),
    ]);

    take_over_once(&new).unwrap();

    assert_eq!(accounts("github", "https://github.com").len(), 2);
    assert!(new.old.borrow().is_empty());
}

#[test]
fn a_sign_in_that_contacted_nothing_yet_is_kept() {
    let (_home, config) = home();
    let yaml = "- host: git.example.com\n  kind: gitea\n";
    std::fs::write(config.join("forges.yaml"), yaml).unwrap();
    let new = Stores::with(&[
        (SERVICE, "github.com", record("gho_1", "ada", "7")),
        (SERVICE, "gitlab.com", record("glpat-1", "ada", "3")),
        (SERVICE, "codeberg.org", record("1", "ada", "5")),
        (SERVICE, "git.example.com", record("2", "ada", "9")),
    ]);

    take_over_once(&new).unwrap();

    assert!(new.old.borrow().is_empty());
    assert_eq!(accounts("github", "https://github.com").len(), 1);
    assert_eq!(accounts("gitlab", "https://gitlab.com").len(), 1);
    assert_eq!(accounts("gitea", "https://codeberg.org").len(), 1);
    assert_eq!(accounts("gitea", "https://git.example.com").len(), 1);
}

#[test]
fn a_second_account_without_an_id_goes_by_its_login() {
    let (_home, config) = home();
    let file = config.join("forge-tokens.json");
    let old = serde_json::json!({"hosts": {"codeberg.org": {
        "ada": {"token": "1"},
        "grace": {"token": "2"},
    }}});
    std::fs::write(&file, old.to_string()).unwrap();
    let new = Stores::default();

    take_over_once(&new).unwrap();

    let kept = accounts("gitea", "https://codeberg.org");
    let ids: Vec<(&str, &str)> = kept
        .iter()
        .map(|kept| (kept.id.as_str(), kept.login.as_str()))
        .collect();
    assert_eq!(ids, [("", "ada"), ("grace", "grace")]);
    let token = new.get("gitea", "https://codeberg.org", "access-token grace");
    assert_eq!(token.unwrap().as_deref(), Some("2"));
    assert_eq!(read_document(&file).unwrap(), old);
}

#[test]
fn an_account_of_the_new_plugins_wins() {
    let (_home, config) = home();
    let address = "https://github.com";
    let files = PluginFiles::new("github").unwrap();
    let text = r#"[{"id":"7","login":"ada","name":"Ada"}]"#;
    files
        .change_local_data(None, &format!("accounts {address}"), Some(text))
        .unwrap();
    let new = Stores::default();
    new.set("github", address, "access-token", "gho_new")
        .unwrap();
    let old = serde_json::json!({"hosts": {"github.com": {
        "ada": record("gho_old", "ada", "7"),
        "grace": record("gho_2", "grace", "8"),
    }}});
    std::fs::write(config.join("forge-tokens.json"), old.to_string()).unwrap();

    take_over_once(&new).unwrap();

    let get = |key| new.get("github", address, key).unwrap();
    assert_eq!(get("access-token").as_deref(), Some("gho_new"));
    assert_eq!(get("access-token 8").as_deref(), Some("gho_2"));
    let kept = accounts("github", address);
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0].other["name"], "Ada");
}

#[test]
fn a_silent_keychain_is_asked_again_later_and_an_answer_only_once() {
    let (home, _config) = home();
    contacted(&["github.com"]);
    let new = Stores::with(&[(SERVICE, "github.com", record("gho_1", "ada", "7"))]);
    new.silent.set(true);
    let marker = home.path().join("state/joy/plugins/forge-accounts-2027-01");

    take_over_once(&new).unwrap();
    new.silent.set(false);
    take_over_once(&new).unwrap();
    assert!(accounts("github", "https://github.com").is_empty());

    let tried = now() - AGAIN_AFTER.as_secs();
    std::fs::write(&marker, tried.to_string()).unwrap();
    take_over_once(&new).unwrap();
    assert_eq!(accounts("github", "https://github.com").len(), 1);
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), DONE);
}

#[test]
fn a_well_known_server_nobody_noted_does_not_keep_the_takeover_open() {
    let (home, _config) = home();
    let silent = Stores::default();
    silent.silent.set(true);
    take_over_once(&silent).unwrap();
    let marker = home.path().join("state/joy/plugins/forge-accounts-2027-01");
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), DONE);
}

#[test]
fn the_servers_of_forges_yaml_become_settings() {
    let (_home, config) = home();
    let yaml = "\
forges:
  - host: Git.Example.com
    kind: gitea
    web_base: https://git.example.com/
    client_id: app
    token_endpoint: https://login.example.com/token
    ca_bundle: /etc/example/ca.pem
  - host: github.com
    kind: github
  - host: code.example.com
    kind: sourcehut
";
    let file = config.join("forges.yaml");
    std::fs::write(&file, yaml).unwrap();

    take_over_once(&Stores::default()).unwrap();

    let servers = PluginFiles::new("gitea").unwrap().servers_in(Layer::Person);
    assert_eq!(
        servers,
        [Server {
            name: "git.example.com".into(),
            address: "https://git.example.com".into(),
            values: BTreeMap::from([
                ("client-id".into(), "app".into()),
                (
                    "token-address".into(),
                    "https://login.example.com/token".into()
                ),
            ]),
        }]
    );
    assert!(PluginFiles::new("github")
        .unwrap()
        .servers_in(Layer::Person)
        .is_empty());
    let config = std::fs::read_to_string(store::global_config_path()).unwrap();
    assert_eq!(config, "ca:\n  bundle: /etc/example/ca.pem\n");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), yaml);
}

#[test]
fn a_setting_the_person_made_is_not_changed() {
    let (_home, config) = home();
    let own = Server {
        name: "Ours".into(),
        address: "https://git.example.com".into(),
        values: BTreeMap::from([("client-id".into(), "mine".into())]),
    };
    let files = PluginFiles::new("gitlab").unwrap();
    files.change_server(Layer::Person, &own).unwrap();
    std::fs::write(store::global_config_path(), "ca:\n  directory: /etc/mine\n").unwrap();
    let yaml = "- host: git.example.com\n  kind: gitlab\n  client_id: old\n  ca_dir: /etc/old\n";
    std::fs::write(config.join("forges.yaml"), yaml).unwrap();

    take_over_once(&Stores::default()).unwrap();

    assert_eq!(files.servers_in(Layer::Person), [own]);
    let config = std::fs::read_to_string(store::global_config_path()).unwrap();
    assert_eq!(config, "ca:\n  directory: /etc/mine\n");
}

#[test]
fn the_kind_of_an_unnamed_server_is_read_off_the_sign_in() {
    let of = |token: &str, scopes: &str, endpoint: Option<&str>| {
        plugin_of(&Record {
            token: token.into(),
            scopes: scopes.into(),
            token_endpoint: endpoint.map(str::to_string),
            ..Record::default()
        })
    };
    assert_eq!(of("github_pat_1", "", None), Some("github"));
    assert_eq!(of("glpat-1", "", None), Some("gitlab"));
    let gitlab = Some("https://git.example.com/oauth/token");
    assert_eq!(of("1", "", gitlab), Some("gitlab"));
    assert_eq!(of("1", "repo,user:email", None), Some("github"));
    assert_eq!(of("1", "write:repository", None), Some("gitea"));
    assert_eq!(of("1", "", None), None);
}
