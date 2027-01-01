// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Which certificates the connector's own client trusts. The default is the
//! operating system's own store, through rustls' platform verifier: the Windows
//! certificate store, the macOS system anchors plus the Keychain trust
//! settings, and on Linux the OpenSSL style default paths
//! (`update-ca-certificates`, `SSL_CERT_FILE`). A corporate CA installed the
//! normal way is trusted with no joy setting.
//!
//! The one escape hatch is Linux only: `ca_bundle` / `ca_dir` in `forges.yaml`,
//! and `http.sslCAInfo` / `http.sslCAPath` from git config. On macOS and
//! Windows those are refused with one sentence per entry that names the entry,
//! where it came from and the step that works there, because the engine cannot
//! honour them either (`GIT_OPT_SET_SSL_CERT_LOCATIONS` is compiled for OpenSSL
//! and mbedTLS only).
//!
//! Not supported: `http.sslVerify`, any way to turn verification off, client
//! certificates.

use std::path::PathBuf;

use crate::config::Instance;
use crate::gitconfig::GitConfig;

pub use joy_plugins::net::trust::Trust;

/// Where a refused entry came from, for the sentence that names it.
const FORGES_YAML: &str = "forges.yaml";
const GIT_CONFIG: &str = "git config";

/// The sentence a person reads when they set a CA location on an operating
/// system whose store joy cannot replace. It is the sentence
/// `joy_core::vcs::proxy` prints for the same entry, and its per OS step is the
/// `tls_untrusted` next step, so a person behind an intercepting CA reads one
/// instruction.
pub fn foreign_ca_sentence(key: &str, source: &str) -> String {
    // The connector ships for Linux, macOS and Windows only, and Linux never
    // reaches this sentence, so the two stores that refuse are the whole
    // choice.
    let step = if cfg!(windows) {
        "your administrator must install the CA in the Windows certificate store"
    } else {
        "add your organisation's CA to the login or System keychain and mark it trusted"
    };
    format!(
        "joy ignores {key} from {source}: it does not apply here, because this system checks \
         certificates against its own store. To trust an internal CA, {step}."
    )
}

/// One configured CA location, with the key it was written under and
/// the place it came from, so that a refusal can name both.
struct Configured {
    key: &'static str,
    source: &'static str,
    path: PathBuf,
}

/// The `forges.yaml` entry wins over the git config key, and whichever
/// answers keeps its own name.
fn configured(
    from_instance: Option<PathBuf>,
    instance_key: &'static str,
    from_git: Option<PathBuf>,
    git_key: &'static str,
) -> Option<Configured> {
    if let Some(path) = from_instance {
        return Some(Configured {
            key: instance_key,
            source: FORGES_YAML,
            path,
        });
    }
    from_git.map(|path| Configured {
        key: git_key,
        source: GIT_CONFIG,
        path,
    })
}

/// The trust for one instance: the configured files where this
/// operating system can honour them, the platform store otherwise.
///
/// `report` receives one refusal sentence per refused entry, so the
/// caller decides where they go (the connector writes them on stderr).
pub fn decide(
    instance: Option<&Instance>,
    config: &GitConfig,
    report: &mut dyn FnMut(&str),
) -> Trust {
    let bundle = configured(
        instance.and_then(|i| i.ca_bundle.clone()),
        "ca_bundle",
        config.get("http", "sslcainfo").map(PathBuf::from),
        "http.sslCAInfo",
    );
    let dir = configured(
        instance.and_then(|i| i.ca_dir.clone()),
        "ca_dir",
        config.get("http", "sslcapath").map(PathBuf::from),
        "http.sslCAPath",
    );
    if bundle.is_none() && dir.is_none() {
        return Trust::Platform;
    }
    if !cfg!(target_os = "linux") {
        // One sentence per entry, not one for the pair: a person who set two
        // keys is told about both, by name.
        for entry in [&bundle, &dir].into_iter().flatten() {
            report(&foreign_ca_sentence(entry.key, entry.source));
        }
        return Trust::Platform;
    }
    Trust::Files {
        bundle: bundle.map(|entry| entry.path),
        dir: dir.map(|entry| entry.path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instance(bundle: Option<&str>) -> Instance {
        Instance {
            host: "git.acme.test".into(),
            kind: "github".into(),
            ca_bundle: bundle.map(PathBuf::from),
            ..Instance::default()
        }
    }

    #[test]
    fn nothing_configured_is_the_platform_store() {
        let mut said = Vec::new();
        let trust = decide(None, &GitConfig::from_text(""), &mut |s| {
            said.push(s.to_string())
        });
        assert_eq!(trust, Trust::Platform);
        assert!(said.is_empty());
    }

    #[test]
    fn the_escape_hatch_is_linux_only_and_says_so_elsewhere() {
        let mut said = Vec::new();
        let trust = decide(
            Some(&instance(Some("/etc/pki/corp.pem"))),
            &GitConfig::from_text(""),
            &mut |s| said.push(s.to_string()),
        );
        if cfg!(target_os = "linux") {
            assert_eq!(
                trust,
                Trust::Files {
                    bundle: Some(PathBuf::from("/etc/pki/corp.pem")),
                    dir: None
                }
            );
            assert!(said.is_empty());
        } else {
            assert_eq!(trust, Trust::Platform);
            assert_eq!(said, vec![foreign_ca_sentence("ca_bundle", "forges.yaml")]);
        }
    }

    // The wording matches `joy_core::vcs::proxy::ca_refusal` on the engine
    // side. The half of joy that refuses is not the half CI runs on, so the
    // wording is checked here on every operating system.
    #[test]
    fn the_refusal_names_the_entry_its_source_and_the_step_of_this_system() {
        let said = foreign_ca_sentence("http.sslCAInfo", "git config");
        assert!(
            said.starts_with(
                "joy ignores http.sslCAInfo from git config: it does not apply here, because \
                 this system checks certificates against its own store. To trust an internal \
                 CA, "
            ),
            "{said}"
        );
        if cfg!(windows) {
            assert!(
                said.ends_with(
                    "your administrator must install the CA in the Windows certificate store."
                ),
                "{said}"
            );
        } else {
            assert!(
                said.ends_with(
                    "add your organisation's CA to the login or System keychain and mark it \
                     trusted."
                ),
                "{said}"
            );
        }
    }

    #[test]
    fn git_configs_ca_keys_are_the_same_hatch() {
        let config = GitConfig::from_text("[http]\n sslCAInfo = /etc/pki/from-git.pem\n");
        let mut said = Vec::new();
        let trust = decide(None, &config, &mut |s| said.push(s.to_string()));
        if cfg!(target_os = "linux") {
            assert_eq!(
                trust,
                Trust::Files {
                    bundle: Some(PathBuf::from("/etc/pki/from-git.pem")),
                    dir: None
                }
            );
        } else {
            assert_eq!(trust, Trust::Platform);
        }
    }
}
