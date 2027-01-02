// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

#![deny(clippy::all)]

// Nothing of the developer's shell and session reaches the unit tests of this
// crate.
#[cfg(test)]
joy_test_env::isolate!();

pub mod auth;
pub mod board;
pub mod boards;
pub mod commit_msg;
pub mod context;
pub mod crypt;
pub mod embedded;
pub mod error;
pub mod event_log;
pub mod filter;
pub mod fortune;
pub mod git_ops;
pub mod guard;
pub mod host;
pub mod identity;
pub mod init;
pub mod items;
pub mod job_lifecycle;
#[cfg(feature = "keychain")]
pub mod keychain;
pub mod managed_block;
pub mod member_files;
pub mod member_id;
pub mod member_ref;
pub mod members_file;
pub mod merge;
pub mod migrations;
pub mod milestones;
pub mod model;
pub mod plugins;
pub mod privacy;
pub mod project_meta;
pub mod redact;
pub mod releases;
pub mod security_md;
pub mod short_id;
pub mod store;
mod store_fs;
pub mod templates;
#[cfg(feature = "tutorial")]
pub mod tutorial;
pub mod update;
pub mod util;
pub mod vcs;
pub mod version_bump;
pub mod version_files;
pub mod when;

pub use joy_model::{forge_secrets, nodes};

/// The ONE process-wide TLS trust decision. No single CA setting exists: Linux
/// verifies against OpenSSL's default paths (which git2's openssl-probe fills,
/// lib.rs:766-771), macOS against system anchors plus keychain trust settings,
/// Windows against its certificate store. A CA installed with
/// `update-ca-certificates`, Keychain Access or group policy is therefore
/// trusted with no joy setting.
///
/// The escape hatch for an image that carries its CA as a file: `ca_bundle` and
/// `ca_dir` from `forges.yaml`, `http.sslCAInfo` and `http.sslCAPath` from git
/// config (libgit2 reads none). Linux only, since
/// `GIT_OPT_SET_SSL_CERT_LOCATIONS` exists for OpenSSL and mbedTLS alone
/// (settings.c:207-223); on macOS and Windows every entry is refused BY NAME
/// with the sentence naming the deciding store. Process-global and run before
/// the first contact: the engine calls it on every entry into libgit2
/// (`vcs::forge::git_environment`), the `Once` makes later calls free.
pub fn apply_ca_locations() {
    static APPLIED: std::sync::Once = std::sync::Once::new();
    APPLIED.call_once(|| apply_ca_decision(ca_locations()));
}

/// The applying half of [`apply_ca_locations`], taking the decision as a
/// parameter. Separate because the `Once` can be spent once per process, while
/// the branch that REPORTS a location libgit2 will not take (a CA believed
/// installed, but not) must stay reachable.
pub fn apply_ca_decision(decision: vcs::proxy::CaDecision) {
    match decision {
        vcs::proxy::CaDecision::Nothing => {}
        vcs::proxy::CaDecision::Apply(entries) => {
            for entry in entries {
                // SAFETY: a libgit2 global option, set inside the `Once` of
                // `apply_ca_locations` and never changed, before any contact of
                // this process is opened.
                let applied = unsafe {
                    match entry.kind {
                        vcs::proxy::CaKind::Bundle => {
                            git2::opts::set_ssl_cert_file(entry.value.as_str())
                        }
                        vcs::proxy::CaKind::Directory => {
                            git2::opts::set_ssl_cert_dir(entry.value.as_str())
                        }
                    }
                };
                match applied {
                    Ok(()) => tracing::info!(
                        key = %entry.key,
                        source = %entry.source,
                        path = %entry.value,
                        "certificate authority location applied"
                    ),
                    Err(e) => tracing::warn!(
                        key = %entry.key,
                        source = %entry.source,
                        path = %entry.value,
                        error = %e,
                        "certificate authority location could not be applied"
                    ),
                }
            }
        }
        vcs::proxy::CaDecision::Refused(sentences) => {
            for sentence in sentences {
                tracing::warn!("{sentence}");
            }
        }
    }
}

/// What this machine's configuration says about CA locations before anything is
/// applied: joy's own config, the two `forges.yaml` keys, then the two git
/// config keys, judged against the certificate store this build talks to.
pub fn ca_locations() -> vcs::proxy::CaDecision {
    ca_locations_at(None)
}

/// [`ca_locations`] with the git config of the repository at `root`.
pub fn ca_locations_at(root: Option<&std::path::Path>) -> vcs::proxy::CaDecision {
    let mut entries = vcs::proxy::config_ca(&personal_ca());
    for entry in vcs::proxy::forges_yaml_ca(&forges_file()) {
        if !entries.iter().any(|known| known.kind == entry.kind) {
            entries.push(entry);
        }
    }
    if let Some(config) = vcs::proxy::git_config_at(root) {
        entries.extend(vcs::proxy::git_config_ca(&config));
    }
    vcs::proxy::ca_decision(entries, vcs::proxy::TrustStore::of_this_build())
}

/// The `ca` section of the person's own config, which a project cannot set.
fn personal_ca() -> model::config::CaConfig {
    #[derive(Default, serde::Deserialize)]
    struct Personal {
        #[serde(default)]
        ca: model::config::CaConfig,
    }
    store::read_yaml::<Personal>(&store::global_config_path())
        .unwrap_or_default()
        .ca
}

/// `~/.config/joy/forges.yaml` (Windows: `%APPDATA%\joy\forges.yaml`),
/// beside the personal config joy already keeps there.
fn forges_file() -> std::path::PathBuf {
    let config = store::global_config_path();
    match config.parent() {
        Some(dir) => dir.join("forges.yaml"),
        None => std::path::PathBuf::from("forges.yaml"),
    }
}
