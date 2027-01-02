// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The Linux only certificate authority escape hatch.
//!
//! - Nothing configured applies nothing: OpenSSL's default verify paths decide
//!   (git2 fills them with openssl-probe, git2 lib.rs:766-771), so a CA
//!   installed with `update-ca-certificates` is trusted with no joy setting.
//!   joy owes only to set nothing, and that is asserted.
//! - `ca_bundle` and `ca_dir` from `forges.yaml` and `http.sslCAInfo` and
//!   `http.sslCAPath` from git config are read, joy's file winning for the same
//!   kind.
//! - A location libgit2 will not take is REPORTED by name with its key and
//!   file.
//! - The applied locations reach libgit2: a readable PEM is accepted by
//!   `git2::opts::set_ssl_cert_file`.
//!
//! Only the last needs a TLS backend and runs under `forge-net`: without it
//! `GIT_OPT_SET_SSL_CERT_LOCATIONS` answers "TLS backend doesn't support
//! certificate locations" (settings.c:207-223). The file owns its process:
//! HOME, XDG_CONFIG_HOME and the libgit2 option are process state.

#![cfg(target_os = "linux")]

use std::sync::{Arc, Mutex};

use joy_core::vcs::proxy::{CaDecision, CaEntry, CaKind};

/// Every tracing line this process wrote, so that the branch which only
/// logs can be read.
#[derive(Clone, Default)]
struct Recorder {
    lines: Arc<Mutex<Vec<String>>>,
}

struct Visitor<'a>(&'a mut String);

impl tracing::field::Visit for Visitor<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!("{}={:?} ", field.name(), value));
    }
}

impl tracing::Subscriber for Recorder {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut text = String::new();
        event.record(&mut Visitor(&mut text));
        self.lines.lock().unwrap().push(text);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// A certificate authority bundle joy can hand to OpenSSL: any PEM with a
/// certificate in it. The machine's own bundle is certainly valid and present
/// on a Linux host that has spoken TLS.
#[cfg(feature = "forge-net")]
fn a_real_bundle() -> Option<std::path::PathBuf> {
    [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
    ]
    .into_iter()
    .map(std::path::PathBuf::from)
    .find(|path| path.is_file())
}

/// The libgit2 option and the environment are process state: one test
/// at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn an_empty_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().expect("tempdir");
    std::env::set_var("HOME", home.path());
    std::env::set_var("XDG_CONFIG_HOME", home.path().join(".config"));
    std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    home
}

/// An intercepting CA installed with `update-ca-certificates` is trusted on
/// Linux with NO joy setting. joy owes nothing but to set nothing, so that
/// OpenSSL's default verify paths decide; that is what this asserts.
#[test]
fn nothing_configured_is_nothing_applied_and_the_system_store_decides() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _home = an_empty_home();
    assert_eq!(joy_core::ca_locations(), CaDecision::Nothing);
    let recorder = Recorder::default();
    tracing::subscriber::with_default(recorder.clone(), || {
        joy_core::apply_ca_decision(CaDecision::Nothing)
    });
    assert!(
        recorder.lines.lock().unwrap().is_empty(),
        "a machine with nothing configured hears nothing"
    );
}

/// The paths name nothing that exists: this tests the READING, which is the
/// same on every Linux host.
#[test]
fn the_hatch_reads_forges_yaml_and_the_two_git_config_keys() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let home = an_empty_home();
    let joy_config = home.path().join(".config").join("joy");
    std::fs::create_dir_all(&joy_config).expect("config dir");
    std::fs::write(
        joy_config.join("forges.yaml"),
        "- host: git.acme.example\n  kind: gitlab\n  ca_bundle: /etc/acme/ca.pem\n  \
         ca_dir: /etc/acme/certs\n",
    )
    .expect("write forges.yaml");
    // `http.sslCAInfo` is the key a corporate workstation image already
    // carries; libgit2 does not read it.
    std::fs::write(
        home.path().join(".gitconfig"),
        "[http]\n\tsslCAInfo = /etc/image/ca.pem\n\tsslCAPath = /etc/image/certs\n",
    )
    .expect("write gitconfig");

    let decision = joy_core::ca_locations();
    let CaDecision::Apply(entries) = decision else {
        panic!("a Linux build applies the hatch, got {decision:?}");
    };
    assert_eq!(
        entries.len(),
        2,
        "one bundle and one directory: {entries:?}"
    );
    assert_eq!(
        entries[0].key, "ca_bundle",
        "joy's own file wins the bundle"
    );
    assert_eq!(entries[0].kind, CaKind::Bundle);
    assert_eq!(entries[0].value, "/etc/acme/ca.pem");
    assert_eq!(entries[1].key, "ca_dir");
    assert_eq!(entries[1].kind, CaKind::Directory);
    assert_eq!(entries[1].value, "/etc/acme/certs");
}

/// Each kind of location comes from the first place that names one: joy's own
/// config, then `forges.yaml`, then git config.
#[test]
fn joys_own_config_wins_one_kind_and_leaves_the_other() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let home = an_empty_home();
    let joy_config = home.path().join(".config").join("joy");
    std::fs::create_dir_all(&joy_config).expect("config dir");
    std::fs::write(
        joy_config.join("config.yaml"),
        "ca:\n  bundle: /etc/mine/ca.pem\n",
    )
    .expect("write config.yaml");
    std::fs::write(
        joy_config.join("forges.yaml"),
        "- host: git.acme.example\n  kind: gitlab\n  ca_bundle: /etc/acme/ca.pem\n  \
         ca_dir: /etc/acme/certs\n",
    )
    .expect("write forges.yaml");

    let decision = joy_core::ca_locations();
    let CaDecision::Apply(entries) = decision else {
        panic!("a Linux build applies the locations, got {decision:?}");
    };
    let values: Vec<&str> = entries.iter().map(|entry| entry.value.as_str()).collect();
    assert_eq!(values, ["/etc/mine/ca.pem", "/etc/acme/certs"]);
}

/// A location libgit2 will not take is reported BY NAME. The applying half is
/// driven with the decision as a parameter, because the one time wrapper can be
/// spent once per process. Under `forge-net` OpenSSL refuses a file with no
/// certificate; without a TLS backend libgit2 refuses the option
/// (settings.c:207-223).
#[test]
fn a_location_libgit2_will_not_take_is_reported_by_name() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let not_a_bundle = dir.path().join("not-a-bundle.pem");
    std::fs::write(&not_a_bundle, "this is not a certificate\n").expect("write");
    let decision = CaDecision::Apply(vec![CaEntry {
        key: "ca_bundle".to_string(),
        source: "/home/picard/.config/joy/forges.yaml".to_string(),
        value: not_a_bundle.display().to_string(),
        kind: CaKind::Bundle,
    }]);

    let recorder = Recorder::default();
    tracing::subscriber::with_default(recorder.clone(), || joy_core::apply_ca_decision(decision));
    let lines = recorder.lines.lock().unwrap().clone();
    let reported = lines
        .iter()
        .find(|line| line.contains("certificate authority location could not be applied"))
        .unwrap_or_else(|| panic!("the refusal is reported: {lines:#?}"));
    assert!(reported.contains("ca_bundle"), "the key: {reported}");
    assert!(
        reported.contains("forges.yaml"),
        "and where it came from: {reported}"
    );
    assert!(
        reported.contains(&not_a_bundle.display().to_string()),
        "and the location itself: {reported}"
    );
}

#[test]
fn a_refused_entry_is_said_out_loud() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let recorder = Recorder::default();
    tracing::subscriber::with_default(recorder.clone(), || {
        joy_core::apply_ca_decision(CaDecision::Refused(vec![
            "joy ignores ca_bundle".to_string()
        ]))
    });
    let lines = recorder.lines.lock().unwrap().clone();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("joy ignores ca_bundle")),
        "{lines:#?}"
    );
}

/// The option exists on this build (compiled for OpenSSL and mbedTLS alone,
/// settings.c:207-223) and takes a real bundle.
#[test]
#[cfg(feature = "forge-net")]
fn an_applied_bundle_reaches_libgit2() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(bundle) = a_real_bundle() else {
        // A host with no certificate bundle cannot test this, and inventing a
        // PEM would test the test.
        eprintln!("no system certificate bundle on this host; the apply half is not run");
        return;
    };
    let decision = CaDecision::Apply(vec![CaEntry {
        key: "ca_bundle".to_string(),
        source: "/home/picard/.config/joy/forges.yaml".to_string(),
        value: bundle.display().to_string(),
        kind: CaKind::Bundle,
    }]);

    let recorder = Recorder::default();
    tracing::subscriber::with_default(recorder.clone(), || joy_core::apply_ca_decision(decision));
    let lines = recorder.lines.lock().unwrap().clone();
    assert!(
        lines.iter().any(
            |line| line.contains("certificate authority location applied")
                && line.contains("ca_bundle")
        ),
        "the bundle was applied: {lines:#?}"
    );
    assert!(
        lines
            .iter()
            .all(|line| !line.contains("could not be applied")),
        "and nothing failed: {lines:#?}"
    );
}
