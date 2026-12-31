// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! An ssh config alias is honoured up to the address joy dials. libgit2 reads
//! no ssh config, so `git@work:owner/repo.git` with `Host work / HostName
//! git.example.com / Port 2222` would be looked up as host `work` on port 22.
//! joy rewrites the address for the contact, leaves the configured remote
//! untouched, and still reads the alias's `IdentityFile` and `User`. Own
//! process: it moves HOME.

use joy_core::vcs::remote_url::{RemoteUrl, Transport};
use joy_core::vcs::{ssh_auth, ssh_config, HostKind};

fn write(path: &std::path::Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

#[test]
fn an_alias_is_dialled_at_its_real_address_and_keeps_its_own_key() {
    let home = tempfile::tempdir().unwrap();
    let ssh = home.path().join(".ssh");
    write(
        &ssh.join("work_ed25519"),
        "-----BEGIN RSA PRIVATE KEY-----\nMIIB\n-----END RSA PRIVATE KEY-----\n",
    );
    write(
        &ssh.join("config"),
        "Host work\n  HostName git.example.com\n  Port 2222\n  User deploy\n\
         \x20 IdentityFile ~/.ssh/work_ed25519\n\
         \nInclude conf.d/*.conf\n\
         \nHost plain\n  HostName git.example.com\n",
    );
    // A config.d fragment of the kind Ubuntu, Fedora and macOS ship an Include
    // line for.
    write(
        &ssh.join("conf.d").join("10-bastion.conf"),
        "Host inside.corp.invalid\n  ProxyJump gateway.corp.invalid\n",
    );
    std::env::set_var("HOME", home.path());
    std::env::set_var("USERPROFILE", home.path());

    // The scp-like remote keeps its form, because the two forms do not mean the
    // same path: the bracketed form is the only scp-like shape that carries a
    // port.
    let dialled = ssh_config::effective_url("git@work:owner/repo.git")
        .expect("the alias names another address");
    assert_eq!(dialled, "[git@git.example.com:2222]:owner/repo.git");
    let parsed = RemoteUrl::parse(&dialled).expect("joy reads back what it wrote");
    assert_eq!(parsed.transport, Transport::Ssh);
    assert_eq!(parsed.host, "git.example.com");
    assert_eq!(parsed.port, Some(2222));
    assert_eq!(parsed.user.as_deref(), Some("git"));
    assert_eq!(
        parsed.path, "owner/repo.git",
        "the scp form's path has no leading slash, and the server is sent it as it stands"
    );

    assert_eq!(
        ssh_config::effective_url("ssh://git@work/owner/repo.git").as_deref(),
        Some("ssh://git@git.example.com:2222/owner/repo.git")
    );
    assert_eq!(
        ssh_config::effective_url("ssh://git@work:29418/owner/repo.git").as_deref(),
        Some("ssh://git@git.example.com:29418/owner/repo.git")
    );
    assert_eq!(ssh_config::effective_url("git@github.com:o/r.git"), None);
    assert_eq!(
        ssh_config::effective_url("https://work/owner/repo.git"),
        None,
        "https is not ssh's business"
    );
    // A connector is asked about the address joy dials, never about the alias:
    // `work` is a name on this machine and no forge has a login for it.
    assert_eq!(
        joy_core::forge_plugins::Target::remote("git@plain:o/r.git"),
        joy_core::forge_plugins::Target::Remote("git@git.example.com:o/r.git".into())
    );
    assert_eq!(
        joy_core::forge_plugins::Target::remote("https://github.com/o/r.git"),
        joy_core::forge_plugins::Target::Remote("https://github.com/o/r.git".into()),
        "a remote the config does not rename is handed over as written"
    );
    assert_eq!(
        ssh_config::effective_url("git@plain:o/r.git").as_deref(),
        Some("git@git.example.com:o/r.git")
    );

    // The contact runs against git.example.com, and the settings for it still
    // come from the `Host work` block: the key and the user the person named
    // there.
    let through_alias = ssh_config::for_contact("git.example.com", Some("git@work:owner/repo.git"));
    assert_eq!(
        through_alias.identity_files,
        vec![ssh.join("work_ed25519")],
        "the alias's own IdentityFile, with ~ expanded"
    );
    assert_eq!(through_alias.user.as_deref(), Some("deploy"));
    let direct = ssh_config::for_contact("git.example.com", Some("git@git.example.com:o/r.git"));
    assert!(direct.identity_files.is_empty());
    assert_eq!(direct.user, None);

    let chain = ssh_auth::chain_for(
        "git.example.com",
        Some("git"),
        &through_alias,
        HostKind::Background,
        &ssh_auth::Agent::Missing,
        false,
    );
    assert_eq!(chain.user, "git");
    assert_eq!(
        chain.candidates,
        vec![ssh_auth::SshCandidate::Key {
            path: ssh.join("work_ed25519"),
            public: None,
            passphrase: None,
        }]
    );

    assert!(
        ssh_config::refusal_for_url("git@inside.corp.invalid:o/r.git")
            .expect("the fragment's rule counts")
            .contains("ProxyJump")
    );
    assert!(ssh_config::refusal_for_url("git@work:o/r.git").is_none());
    assert!(ssh_config::refusal_for_url("git@github.com:o/r.git").is_none());
}
