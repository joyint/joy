// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What an older joy left on the machine, used by the plugins.

use joy_core::migrations::m_2027_01_forge_accounts::{take_over, Secrets};
use joy_core::plugins::remote::Access;
use joy_core::plugins::Error;
use joy_forge_fake::{FakeForge, Reply};
use joy_plugins::local::{Holder, Keychain};
use joy_plugins::services::{SecretScope, Secrets as _};
use joy_plugins::signature::JOYINT;

use crate::desk::{asking, Desk};

struct OfThisMachine;

fn keychain(plugin: &str) -> Result<Keychain, Error> {
    Keychain::new(plugin, &Holder::Maker(JOYINT.into()), None)
}

impl Secrets for OfThisMachine {
    fn get(&self, plugin: &str, address: &str, key: &str) -> Result<Option<String>, Error> {
        keychain(plugin)?.get(SecretScope::User, address, key)
    }

    fn set(&self, plugin: &str, address: &str, key: &str, value: &str) -> Result<(), Error> {
        keychain(plugin)?.set(SecretScope::User, address, key, Some(value))
    }
}

#[test]
fn both_accounts_of_an_older_joy_are_still_signed_in() {
    let desk = Desk::new();
    let forge = FakeForge::start(|call| match call.path.as_str() {
        "/api/v3/repos/acme/api" => Reply::json(200, r#"{"permissions":{"push":true}}"#),
        _ => Reply::not_found(),
    });
    let config = desk.path().join("joy");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("forges.yaml"),
        format!(
            "forges:\n  - host: {}\n    kind: github\n    web_base: {}\n    client_id: app\n",
            forge.authority(),
            forge.base()
        ),
    )
    .unwrap();
    let record = |token: &str, id: &str| {
        serde_json::json!({
            "token": token,
            "user_id": id,
            "refresh_token": format!("{token}-refresh"),
            "expires_at": "2999-01-01T00:00:00Z",
        })
    };
    let tokens = serde_json::json!({ "hosts": { forge.authority(): {
        "anna": record("gho_anna", "7"),
        "ben": record("gho_ben", "8"),
    }}});
    std::fs::write(config.join("forge-tokens.json"), tokens.to_string()).unwrap();

    take_over(&OfThisMachine);

    let github = desk.plugin("github");
    let logins: Vec<String> = github
        .accounts(&forge.base(), &asking())
        .unwrap()
        .into_iter()
        .map(|account| account.login)
        .collect();
    assert_eq!(logins, ["anna", "ben"]);
    let url = format!("{}/acme/api.git", forge.base());
    for (account, token) in [("7", "gho_anna"), ("ben", "gho_ben")] {
        let asking = asking().with_account(Some(account.into()));
        let credential = github
            .credential(&url, Access::Write, false, &asking)
            .unwrap();
        assert_eq!(credential.secret, token);
    }
    assert!(!config.join("forge-tokens.json").exists());
}
