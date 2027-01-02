// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use super::*;

struct Fake {
    id: &'static str,
    server: &'static str,
}

impl RemotePlugin for Fake {
    fn id(&self) -> &str {
        self.id
    }
    fn display(&self) -> &str {
        self.id
    }
    fn handles(&self, url: &str, _: &Asking) -> bool {
        url.contains(self.server)
    }
    fn servers(&self, _: &Asking) -> Vec<Server> {
        Vec::new()
    }
    fn accounts(&self, _: &str, _: &Asking) -> Result<Vec<Account>, Error> {
        Ok(Vec::new())
    }
    fn credential(&self, _: &str, _: Access, _: bool, _: &Asking) -> Result<Credential, Refusal> {
        Ok(Credential {
            username: "anna".into(),
            secret: "s3cr3t".into(),
            proven: true,
            ttl_s: 60,
        })
    }
    fn web_url(&self, _: &str, _: &Asking) -> Option<String> {
        None
    }
    fn account(&self, _: &str, _: &Asking) -> Result<Account, Error> {
        Ok(Account::default())
    }
    fn own_keys(&self, _: &str, _: &[String], _: &Asking) -> Vec<String> {
        Vec::new()
    }
    fn recognise_address(&self, _: &str, _: &Asking) -> Option<String> {
        None
    }
    fn publish_release(&self, _: &str, _: &Release, _: &Asking) -> Result<Option<String>, Error> {
        Ok(None)
    }
    fn repositories(&self) -> Option<&dyn Repositories> {
        None
    }
}

struct Fakes;

impl RemotePlugins for Fakes {
    fn list(&self, asking: &Asking) -> Vec<Arc<dyn RemotePlugin>> {
        let fake = |id, server| Arc::new(Fake { id, server }) as Arc<dyn RemotePlugin>;
        let mut plugins = vec![fake("one", "one.example.com"), fake("two", "example.com")];
        if asking.root.is_some() {
            plugins.push(fake("of-the-project", "git.example.org"));
        }
        plugins
    }

    fn refused(&self, _: &Asking) -> Vec<Arc<dyn RemotePlugin>> {
        vec![Arc::new(Fake {
            id: "three",
            server: "git.example.net",
        })]
    }
}

fn remotes(url: &str) -> Vec<(String, String)> {
    vec![("origin".to_string(), url.to_string())]
}

#[test]
fn without_a_registration_nobody_answers() {
    let asking = Asking::rootless();
    assert!(all(&asking).is_empty());
    assert!(by_id("one", &asking).is_none());
    assert!(responsible(
        None,
        &remotes("https://one.example.com/acme/api.git"),
        &asking
    )
    .is_none());
}

#[test]
fn the_projects_word_decides_before_the_address() {
    register(Arc::new(Fakes));
    let asking = Asking::rootless();
    let at_one = remotes("https://one.example.com/acme/api.git");
    let chosen = |forge: Option<&str>| {
        responsible(forge, &at_one, &asking).map(|(plugin, _)| plugin.id().to_string())
    };
    assert_eq!(chosen(None).as_deref(), Some("one"));
    assert_eq!(chosen(Some("two")).as_deref(), Some("two"));
    assert_eq!(chosen(Some("none")), None);
    assert!(responsible(None, &[], &asking).is_none());
    assert_eq!(
        handling("https://one.example.com/acme/api.git", &asking).len(),
        2
    );
}

#[test]
fn a_project_brings_plugins_of_its_own() {
    register(Arc::new(Fakes));
    let of_project = remotes("https://git.example.org/acme/api.git");
    let chosen = |forge, asking: &Asking| {
        responsible(forge, &of_project, asking).map(|(plugin, _)| plugin.id().to_string())
    };
    let here = Asking::in_project("/projects/shop");
    for forge in [None, Some("of-the-project")] {
        assert_eq!(chosen(forge, &here).as_deref(), Some("of-the-project"));
        assert_eq!(chosen(forge, &Asking::rootless()), None);
    }
}

#[test]
fn a_refused_plugin_is_told_apart_from_none() {
    register(Arc::new(Fakes));
    let asking = Asking::rootless();
    let url = "https://git.example.net:8443/acme/api.git";
    let theirs = remotes(url);
    assert!(responsible(None, &theirs, &asking).is_none());
    for forge in [None, Some("three")] {
        let refused = refused_for(forge, &theirs, &asking).unwrap();
        assert_eq!(refused.id(), "three");
    }
    let elsewhere = remotes("https://git.example.org/acme/api.git");
    assert!(refused_for(None, &elsewhere, &asking).is_none());

    use crate::vcs::{contact::ContactDirection, resolver};
    for (url, refused) in [(url, true), (elsewhere[0].1.as_str(), false)] {
        resolver::host_facts(url, None, HostKind::Background, ContactDirection::Push);
        let host = crate::vcs::contact::host_of(url);
        assert_eq!(resolver::plugin_not_allowed(&host, url), refused, "{url}");
    }
}

#[test]
fn a_project_names_no_refused_plugin_as_its_forge() {
    register(Arc::new(Fakes));
    let mut project = crate::model::project::Project::new("Shop".into(), None);
    let mut said = |forge| {
        let refused = crate::project_meta::set_value(&mut project, "forge", forge);
        refused.unwrap_err().to_string()
    };
    assert!(said("three").contains("`joy plugins enable three` allows it"));
    assert!(said("four").contains("unsupported forge 'four'"));
}

#[test]
fn a_credential_never_prints_its_secret() {
    let credential = Fakes.list(&Asking::rootless())[0]
        .credential(
            "https://one.example.com",
            Access::Read,
            false,
            &Asking::rootless(),
        )
        .unwrap();
    assert!(!format!("{credential:?}").contains("s3cr3t"));
}

#[test]
fn the_primary_address_comes_first_and_an_unverified_one_never() {
    let address = |address: &str, primary, verified| MailAddress {
        address: address.into(),
        primary,
        verified,
    };
    let account = Account {
        addresses: vec![
            address("second@example.com", false, true),
            address("open@example.com", false, false),
            address("first@example.com", true, true),
        ],
        ..Account::default()
    };
    assert_eq!(
        account.verified_addresses(),
        ["first@example.com", "second@example.com"]
    );
}

#[test]
fn a_project_is_set_to_a_plugin_of_its_own() {
    use crate::project_meta::{set_value, set_value_in};
    register(Arc::new(Fakes));
    let root = std::path::Path::new("/projects/shop");
    let mut project = crate::model::Project::new("Shop".into(), Some("SH".into()));

    let refused = set_value(&mut project, "forge", "of-the-project").unwrap_err();
    assert!(refused.to_string().contains("one, two, none"), "{refused}");
    set_value_in(root, &mut project, "forge", "of-the-project").unwrap();
    assert_eq!(project.forge.as_deref(), Some("of-the-project"));
    assert!(set_value_in(root, &mut project, "forge", "three").is_err());
}
