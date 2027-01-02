// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Loading a plugin and running its commands.

use std::sync::Arc;

use joy_core::plugins::files::{Layer, PluginFiles, Server};
use joy_core::plugins::Error;
use joy_plugins::rights::{self, ItemRights};
use joy_plugins::{LoadError, Plugin};

use crate::host::{example, run, scope, Home};

#[test]
fn a_module_says_who_it_is_and_what_it_wants() {
    let _home = Home::new();
    let plugin = example();
    let manifest = plugin.manifest();
    assert_eq!(
        (manifest.id.as_str(), manifest.version.as_str()),
        ("example", "1.2.3")
    );
    assert!(manifest.rights.vouches_identity);
    assert!(plugin.parts().remote && plugin.parts().repositories && plugin.parts().wake);
    assert_eq!(plugin.commands().unwrap()[0].name, "get");
    let keys: Vec<String> = plugin
        .settings()
        .unwrap()
        .into_iter()
        .map(|field| field.key)
        .collect();
    assert_eq!(keys, ["view", "server", "region", "client-id"]);
}

#[test]
fn another_file_is_no_plugin() {
    let _home = Home::new();
    let cut_off = &joy_test_plugin::EXAMPLE[..1000];
    for bytes in [&b"hello"[..], b"", b"\0asm\x01\0\0\0", cut_off] {
        assert!(matches!(Plugin::load(bytes), Err(LoadError::Mismatch(_))));
    }
}

#[test]
fn a_translated_module_is_kept_and_a_damaged_one_is_made_again() {
    let _home = Home::new();
    example();
    let dir = joy_core::store::cache_base_dir()
        .unwrap()
        .join("joy")
        .join("plugins");
    let files = || -> Vec<_> {
        std::fs::read_dir(&dir)
            .unwrap()
            .map(|file| file.unwrap().path())
            .collect()
    };
    let [kept] = &files()[..] else {
        panic!("one translated module: {:?}", files());
    };
    std::fs::write(kept, "damaged").unwrap();
    assert_eq!(example().manifest().id, "example");
    assert!(std::fs::metadata(kept).unwrap().len() > 1000);
    assert_eq!(files().len(), 1);
}

#[test]
fn nothing_stays_in_memory_and_data_stays_in_storage() {
    let _home = Home::new();
    let plugin = example();
    let scope = scope(&plugin);
    for _ in 0..2 {
        assert_eq!(run(&plugin, &scope, "calls", &[]).unwrap(), "1");
    }
    run(&plugin, &scope, "store", &[("text", "kept")]).unwrap();
    plugin.wake(&scope).unwrap();
    plugin.wake(&scope).unwrap();
    let data = PluginFiles::new("example")
        .unwrap()
        .local_data(None)
        .unwrap();
    assert_eq!(data["note"], "kept");
    assert_eq!(data["woken"], "2");
}

#[test]
fn only_the_named_variables_and_no_files_are_seen() {
    let _home = Home::new();
    let plugin = example();
    let scope = scope(&plugin);
    assert_eq!(
        run(&plugin, &scope, "env", &[]).unwrap(),
        "EXAMPLE_TOKEN=abc"
    );
    assert_eq!(run(&plugin, &scope, "files", &[]).unwrap(), "closed");
}

#[test]
fn items_are_read_and_written_as_far_as_allowed() {
    let _home = Home::new();
    let plugin = example();
    let mut scope = scope(&plugin);
    assert_eq!(
        run(&plugin, &scope, "create", &[("title", "New")]).unwrap(),
        "New"
    );
    assert_eq!(run(&plugin, &scope, "items", &[]).unwrap(), "1");
    assert_eq!(run(&plugin, &scope, "encrypted", &[]).unwrap(), "X-9");
    let refused = run(&plugin, &scope, "comment", &[]);
    assert!(matches!(refused, Err(Error::Denied(_))), "{refused:?}");

    scope.rights.items = ItemRights::READ;
    let refused = run(&plugin, &scope, "create", &[("title", "New")]);
    assert!(matches!(refused, Err(Error::Denied(_))), "{refused:?}");

    scope.rights.items |= ItemRights::CREATE;
    scope.services.project = None;
    let refused = run(&plugin, &scope, "items", &[]);
    assert!(matches!(refused, Err(Error::Unavailable(_))), "{refused:?}");
}

#[cfg(unix)]
#[test]
fn only_the_named_command_runs_and_no_shell_reads_it() {
    use std::os::unix::fs::PermissionsExt;

    let home = Home::new();
    let programs = home.path().join("programs");
    let echo = programs.join("echo");
    std::fs::write(&echo, "#!/bin/sh\nprintf '%s\\n' \"$*\"\n").unwrap();
    std::fs::set_permissions(&echo, std::fs::Permissions::from_mode(0o700)).unwrap();
    let plugin = example();
    let mut scope = scope(&plugin);
    let said = run(&plugin, &scope, "exec", &[("name", "$HOME; ls")]).unwrap();
    assert_eq!(said.trim(), "--name $HOME; ls");
    let refused = run(&plugin, &scope, "exec-other", &[]);
    assert!(matches!(refused, Err(Error::Denied(_))), "{refused:?}");
    scope.services.exec = None;
    let refused = run(&plugin, &scope, "exec", &[("name", "x")]);
    assert!(matches!(refused, Err(Error::Unavailable(_))), "{refused:?}");
}

#[test]
fn a_secret_belongs_to_one_address_and_one_maker() {
    use joy_plugins::local::{Holder, Keychain};
    use joy_plugins::services::{SecretScope, Secrets};

    let _home = Home::new();
    let plugin = example();
    let scope = scope(&plugin);
    let stored = run(&plugin, &scope, "sign-in", &[("token", "s3cr3t")]).unwrap();
    assert_eq!(stored, "s3cr3t");

    let secret = |holder: &str, address: &str| {
        Keychain::new("example", &Holder::Maker(holder.into()), None)
            .unwrap()
            .get(
                SecretScope::User,
                address,
                joy_core::forge_secrets::ACCESS_TOKEN,
            )
            .unwrap()
    };
    assert_eq!(
        secret("example", "https://git.example.com/").as_deref(),
        Some("s3cr3t")
    );
    assert_eq!(secret("example", "https://other.example.com"), None);
    assert_eq!(secret("somebody", "https://git.example.com"), None);
}

#[test]
fn a_lock_ends_with_the_call_that_took_it() {
    let _home = Home::new();
    let plugin = example();
    let scope = scope(&plugin);
    let held = scope
        .services
        .storage
        .lock(
            joy_plugins::services::StorageScope::User,
            "one",
            std::time::Duration::ZERO,
        )
        .unwrap();
    assert_eq!(run(&plugin, &scope, "lock", &[]).unwrap(), "false");
    drop(held);
    let stopped = run(&plugin, &scope, "lock-and-stop", &[]);
    assert!(matches!(stopped, Err(Error::Failed(_))), "{stopped:?}");
    assert_eq!(run(&plugin, &scope, "lock", &[]).unwrap(), "true");
}

#[test]
fn a_persons_setting_wins_over_the_projects() {
    use joy_plugins::local::{change_setting, Files, ValueFor};

    let home = Home::new();
    let root = home.path().join("project");
    std::fs::create_dir_all(root.join(".joy")).unwrap();
    let plugin = example();
    let mut scope = scope(&plugin);
    scope.services.config = Arc::new(Files::of(&plugin, Some(&root)).unwrap());
    let read = || run(&plugin, &scope, "setting", &[("key", "view")]).unwrap();

    assert_eq!(read(), "");
    change_setting(
        &plugin,
        Some(&root),
        "view",
        None,
        ValueFor::Everybody,
        Some("all"),
    )
    .unwrap();
    assert_eq!(read(), "all");
    assert!(root
        .join(".joy/plugins/example/config.defaults.yaml")
        .exists());
    change_setting(
        &plugin,
        Some(&root),
        "view",
        None,
        ValueFor::Me,
        Some("mine"),
    )
    .unwrap();
    assert_eq!(read(), "mine");
    change_setting(&plugin, Some(&root), "view", None, ValueFor::Me, None).unwrap();
    assert_eq!(read(), "all");

    let server = Server {
        name: "Ours".into(),
        address: "https://git.example.org".into(),
        ..Server::default()
    };
    PluginFiles::new("example")
        .unwrap()
        .change_server(Layer::Person, &server)
        .unwrap();
    assert_eq!(
        run(&plugin, &scope, "servers", &[]).unwrap(),
        "https://git.example.org,https://git.example.com"
    );
}

#[test]
fn the_declaration_alone_decides_which_layer_counts() {
    use joy_plugins::local::{change_setting, Files, ValueFor};

    let home = Home::new();
    let root = home.path().join("project");
    std::fs::create_dir_all(root.join(".joy")).unwrap();
    let plugin = example();
    let mut scope = scope(&plugin);
    scope.services.config = Arc::new(Files::of(&plugin, Some(&root)).unwrap());
    let read = |key: &str| run(&plugin, &scope, "setting", &[("key", key)]).unwrap();
    let files = PluginFiles::new("example").unwrap();

    files
        .change_setting(Layer::Project(&root), "server", Some("https://one.example"))
        .unwrap();
    files
        .change_setting(Layer::Person, "view", Some("mine"))
        .unwrap();
    assert_eq!(read("server"), "");
    assert_eq!(read("view"), "");

    let listed = Server {
        name: "Ours".into(),
        address: "https://git.example.org".into(),
        ..Server::default()
    };
    files.change_server(Layer::Project(&root), &listed).unwrap();
    assert_eq!(
        run(&plugin, &scope, "servers", &[]).unwrap(),
        "https://git.example.com"
    );

    change_setting(
        &plugin,
        None,
        "server",
        None,
        ValueFor::Me,
        Some("https://two.example"),
    )
    .unwrap();
    assert_eq!(read("server"), "https://two.example");
    assert!(!root.join(".joy/plugins/example/config.yaml").exists());
    let refused = change_setting(&plugin, None, "view", None, ValueFor::Me, Some("x"));
    assert!(matches!(refused, Err(Error::Unavailable(_))), "{refused:?}");
}

#[test]
fn a_value_that_comes_with_the_plugin_holds_on_a_computer_and_never_on_a_platform() {
    use joy_plugins::local::Files;
    use joy_plugins::services::Config;

    let _home = Home::new();
    let plugin = example();
    let computer = Files::of(&plugin, None).unwrap();
    let platform = || Files::of(&plugin, None).unwrap().without_built_in();
    let known = "https://git.example.com";
    let shipped = |files: &Files| {
        files
            .servers()
            .into_iter()
            .find(|server| server.address == known)
            .and_then(|server| {
                let found = server.values.into_iter();
                found.into_iter().find(|(key, _)| key == "client-id")
            })
            .map(|(_, value)| value)
    };

    assert_eq!(computer.get("region").as_deref(), Some("shipped-region"));
    assert_eq!(shipped(&computer).as_deref(), Some("shipped-id"));
    assert_eq!(platform().get("region"), None);
    assert_eq!(shipped(&platform()), None);

    let files = PluginFiles::new("example").unwrap();
    files
        .change_setting(Layer::Person, "region", Some("own-region"))
        .unwrap();
    let mut listed = Server {
        name: "Ours".into(),
        address: known.into(),
        ..Server::default()
    };
    listed.values.insert("client-id".into(), String::new());
    files.change_server(Layer::Person, &listed).unwrap();
    assert_eq!(computer.get("region").as_deref(), Some("own-region"));
    assert_eq!(shipped(&computer).as_deref(), Some("shipped-id"));
    assert_eq!(platform().get("region").as_deref(), Some("own-region"));
    assert_eq!(shipped(&platform()), None);

    listed.values.insert("client-id".into(), "own-id".into());
    files.change_server(Layer::Person, &listed).unwrap();
    assert_eq!(shipped(&computer).as_deref(), Some("own-id"));
    assert_eq!(shipped(&platform()).as_deref(), Some("own-id"));
}

#[test]
fn a_plugin_says_how_it_stands_and_joy_answers_the_missing_setup_itself() {
    use joy_plugins::local::Files;
    use joy_plugins::Word;

    let _home = Home::new();
    let plugin = example();
    let mut scope = scope(&plugin);
    let state = plugin.state(&scope).unwrap();
    assert_eq!(state.word, Word::NeedsSignIn);
    assert_eq!(state.command.as_deref(), Some("get"));
    assert!(plugin
        .missing_setup(scope.services.config.as_ref())
        .is_empty());

    scope.services.config = Arc::new(Files::of(&plugin, None).unwrap().without_built_in());
    let missing = plugin.missing_setup(scope.services.config.as_ref());
    assert_eq!(missing, ["region", "client-id"]);
    let state = plugin.state(&scope).unwrap();
    assert_eq!(state.word, Word::NeedsSetup);
    assert!(
        state.sentence.contains("administrator"),
        "{}",
        state.sentence
    );

    let files = PluginFiles::new("example").unwrap();
    files
        .change_setting(Layer::Person, "region", Some("operator"))
        .unwrap();
    let mut listed = Server {
        name: "Ours".into(),
        address: "https://git.example.com".into(),
        ..Server::default()
    };
    listed
        .values
        .insert("client-id".into(), "operator-id".into());
    files.change_server(Layer::Person, &listed).unwrap();
    assert!(plugin
        .missing_setup(scope.services.config.as_ref())
        .is_empty());
    assert_eq!(plugin.state(&scope).unwrap().word, Word::NeedsSignIn);
}

#[test]
fn a_call_knows_its_person_and_their_time() {
    let _home = Home::new();
    let plugin = example();
    let mut scope = scope(&plugin);
    scope.services.zone = Arc::new(|_| 3600);
    assert_eq!(
        run(&plugin, &scope, "caller", &[]).unwrap(),
        "anna@example.com"
    );
    assert_eq!(run(&plugin, &scope, "offset", &[]).unwrap(), "3600");
}

#[test]
fn a_refused_value_says_why() {
    let _home = Home::new();
    let plugin = example();
    let scope = scope(&plugin);
    assert_eq!(plugin.check(&scope, "view", "all"), Ok(()));
    assert_eq!(
        plugin.check(&scope, "view", "wrong"),
        Err(Error::Invalid("this is wrong".into()))
    );
    assert_eq!(
        plugin.choices(&scope, "plan", Some("a")).unwrap(),
        [("plan".to_string(), "a".to_string())]
    );
}

#[test]
fn a_plugin_without_rights_gets_nothing() {
    let _home = Home::new();
    let plugin = example();
    let mut scope = scope(&plugin);
    scope.rights = rights::none();
    assert_eq!(run(&plugin, &scope, "env", &[]).unwrap(), "");
    for command in ["items", "encrypted", "create", "exec"] {
        let refused = run(&plugin, &scope, command, &[("name", "x"), ("title", "x")]);
        assert!(
            matches!(refused, Err(Error::Denied(_))),
            "{command}: {refused:?}"
        );
    }
}

#[test]
fn a_plugin_gets_a_fixed_amount_of_memory() {
    let _home = Home::new();
    let plugin = example();
    let scope = scope(&plugin);
    let fill = |megabytes| run(&plugin, &scope, "fill", &[("megabytes", megabytes)]);
    assert_eq!(fill("100").unwrap(), "100");
    assert_eq!(
        fill("300"),
        Err(Error::Failed(
            "the plugin Example used more than 256 MB of memory".into()
        ))
    );
}
