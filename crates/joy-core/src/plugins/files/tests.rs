// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use super::*;

/// A home of its own. Each case runs in a process of its own.
fn home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", dir.path());
    std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config"));
    std::env::set_var("XDG_STATE_HOME", dir.path().join("state"));
    dir
}

fn files() -> PluginFiles {
    PluginFiles::new("example").unwrap()
}

#[test]
fn an_id_is_a_plain_directory_name() {
    for id in ["github", "my-plugin2"] {
        assert!(valid_id(id), "{id}");
    }
    for id in ["", "..", "a/b", "a\\b", "Upper", "-x", "a b", "a."] {
        assert!(!valid_id(id), "{id}");
    }
}

#[test]
fn the_later_layer_wins() {
    let home = home();
    let root = home.path().join("project");
    let files = files();
    let all = [
        Layer::Project(&root),
        Layer::Person,
        Layer::PersonInProject(&root),
    ];
    let value = |expected: &str| {
        assert_eq!(
            files.setting_in_force(&all, "pace").as_deref(),
            Some(expected)
        );
    };
    assert_eq!(files.setting_in_force(&all, "pace"), None);
    files
        .change_setting(Layer::Project(&root), "pace", Some("1"))
        .unwrap();
    value("1");
    files
        .change_setting(Layer::Person, "pace", Some("2"))
        .unwrap();
    value("2");
    files
        .change_setting(Layer::PersonInProject(&root), "pace", Some("3"))
        .unwrap();
    value("3");
    files
        .change_setting(Layer::PersonInProject(&root), "pace", None)
        .unwrap();
    value("2");
    assert_eq!(
        files.setting_in_force(&[Layer::Person], "pace").as_deref(),
        Some("2")
    );
}

#[test]
fn one_layer_answers_for_itself() {
    let home = home();
    let root = home.path().join("project");
    let files = files();
    files
        .change_setting(Layer::Project(&root), "pace", Some("1"))
        .unwrap();
    files
        .change_setting(Layer::Person, "pace", Some("2"))
        .unwrap();
    let in_layer = |layer| files.setting_in(layer, "pace").unwrap();
    assert_eq!(in_layer(Layer::Project(&root)).as_deref(), Some("1"));
    assert_eq!(in_layer(Layer::Person).as_deref(), Some("2"));
    assert_eq!(in_layer(Layer::PersonInProject(&root)), None);
}

#[test]
fn a_change_keeps_what_else_the_file_holds() {
    let home = home();
    let path = files().settings_path(Layer::Person);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "pace: 30\nquiet: true\n").unwrap();
    files()
        .change_setting(Layer::Person, "plan", Some("7"))
        .unwrap();
    assert_eq!(
        files()
            .setting_in_force(&[Layer::Person], "pace")
            .as_deref(),
        Some("30")
    );
    assert_eq!(
        files()
            .setting_in_force(&[Layer::Person], "quiet")
            .as_deref(),
        Some("true")
    );
    assert_eq!(
        files()
            .setting_in_force(&[Layer::Person], "plan")
            .as_deref(),
        Some("7")
    );
    assert!(path.starts_with(home.path()));
}

#[test]
fn an_unreadable_file_is_never_overwritten() {
    let _home = home();
    let path = files().settings_path(Layer::Person);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "pace: [").unwrap();
    assert!(files()
        .change_setting(Layer::Person, "pace", Some("1"))
        .is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "pace: [");
}

#[test]
fn a_layer_lists_its_servers_by_address() {
    let _home = home();
    let server = |address: &str, client: &str| Server {
        name: address.to_string(),
        address: address.to_string(),
        values: BTreeMap::from([("client-id".to_string(), client.to_string())]),
    };
    let files = files();
    files
        .change_server(Layer::Person, &server("https://a.example.com", "one"))
        .unwrap();
    files
        .change_server(Layer::Person, &server("https://a.example.com", "two"))
        .unwrap();
    files
        .change_server(Layer::Person, &server("https://b.example.com", "three"))
        .unwrap();
    assert_eq!(
        files.servers_in(Layer::Person),
        vec![
            server("https://a.example.com", "two"),
            server("https://b.example.com", "three")
        ]
    );
    files
        .remove_server(Layer::Person, "https://b.example.com")
        .unwrap();
    assert_eq!(files.servers_in(Layer::Person).len(), 1);
}

#[test]
fn two_projects_keep_their_local_data_apart() {
    let home = home();
    let (one, two) = (home.path().join("one"), home.path().join("two"));
    for root in [&one, &two] {
        std::fs::create_dir_all(root).unwrap();
    }
    let files = files();
    files
        .change_local_data(Some(&one), "last", Some("x"))
        .unwrap();
    assert_eq!(files.local_data(Some(&one)).unwrap()["last"], "x");
    assert!(files.local_data(Some(&two)).unwrap().is_empty());
    assert!(files.local_data(None).unwrap().is_empty());
    assert!(!one.join(".joy").exists());
}

#[test]
fn a_lock_is_held_until_it_is_dropped() {
    let _home = home();
    let files = files();
    let held = files.lock(None, "sync", Duration::ZERO).unwrap();
    assert!(held.is_some());
    assert!(files.lock(None, "sync", Duration::ZERO).unwrap().is_none());
    assert!(files.lock(None, "other", Duration::ZERO).unwrap().is_some());
    drop(held);
    assert!(files.lock(None, "sync", Duration::ZERO).unwrap().is_some());
}

#[test]
fn a_change_of_shared_data_keeps_what_another_process_wrote() {
    let home = home();
    let root = home.path().join("project");
    let files = files();
    let mut ours = files.shared_data(&root).unwrap();
    let mut theirs = files.shared_data(&root).unwrap();
    files
        .change_shared_data(&root, &mut ours, "a", Some("1"))
        .unwrap();
    files
        .change_shared_data(&root, &mut theirs, "b", Some("2"))
        .unwrap();
    assert_eq!(theirs.get("a"), Some("1"));
    files
        .change_shared_data(&root, &mut ours, "c", Some("3"))
        .unwrap();
    assert_eq!(ours.keys(), ["a", "b", "c"]);
    assert_eq!(files.shared_data(&root).unwrap(), ours);
}

#[test]
fn a_server_is_listed_for_as_long_as_it_has_a_value() {
    let _home = home();
    let files = files();
    let set = |key: &str, value: Option<&str>| {
        files
            .change_server_value(Layer::Person, "git.example.com", key, value)
            .unwrap();
    };
    set("client_id", Some("1"));
    set("icon", Some("git"));
    let listed = files.servers_in(Layer::Person);
    assert_eq!(listed[0].address, "git.example.com");
    assert_eq!(listed[0].values["client_id"], "1");
    set("client_id", None);
    set("missing", None);
    assert_eq!(files.servers_in(Layer::Person).len(), 1);
    set("icon", None);
    assert!(files.servers_in(Layer::Person).is_empty());
}
