// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Which certificates joy's HTTP client trusts: the operating system's own
//! store, or on Linux exactly the files a person configured.

use std::path::{Path, PathBuf};

use joy_core::vcs::proxy::{CaDecision, CaKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    /// The operating system's own store.
    Platform,
    /// Exactly these PEM files and directories, Linux only.
    Files {
        bundle: Option<PathBuf>,
        dir: Option<PathBuf>,
    },
}

impl Trust {
    /// What `joy_core::ca_locations` decided, with the sentences for entries
    /// this system cannot honour.
    pub fn of(decision: CaDecision) -> (Trust, Vec<String>) {
        let entries = match decision {
            CaDecision::Nothing => return (Trust::Platform, Vec::new()),
            CaDecision::Refused(sentences) => return (Trust::Platform, sentences),
            CaDecision::Apply(entries) => entries,
        };
        let path = |kind: CaKind| {
            let entry = entries.iter().find(|entry| entry.kind == kind)?;
            Some(PathBuf::from(&entry.value))
        };
        let trust = Trust::Files {
            bundle: path(CaKind::Bundle),
            dir: path(CaKind::Directory),
        };
        (trust, Vec::new())
    }
}

/// Every certificate in a bundle file and a directory of PEM files.
pub fn certificates(bundle: Option<&Path>, dir: Option<&Path>) -> Result<Vec<Vec<u8>>, String> {
    let mut ders: Vec<Vec<u8>> = Vec::new();
    if let Some(path) = bundle {
        ders.extend(read_pem(path)?);
    }
    if let Some(path) = dir {
        let entries = std::fs::read_dir(path)
            .map_err(|e| format!("{} is not readable: {e}", path.display()))?;
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| matches!(ext, "pem" | "crt" | "cer" | "0"))
            })
            .collect();
        files.sort();
        for file in files {
            ders.extend(read_pem(&file)?);
        }
    }
    if ders.is_empty() {
        return Err("no certificate was found in the configured CA bundle or directory".into());
    }
    Ok(ders)
}

/// The DER bodies of every CERTIFICATE block in a PEM file. A minimal reader:
/// it only needs certificates out of a file a distribution wrote.
fn read_pem(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("{} is not readable: {e}", path.display()))?;
    let mut out = Vec::new();
    let mut base64 = String::new();
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("-----BEGIN") && line.contains("CERTIFICATE") {
            inside = true;
            base64.clear();
            continue;
        }
        if line.starts_with("-----END") && line.contains("CERTIFICATE") {
            inside = false;
            out.push(decode_base64(&base64).ok_or_else(|| {
                format!(
                    "{} carries a certificate joy could not read",
                    path.display()
                )
            })?);
            base64.clear();
            continue;
        }
        if inside {
            base64.push_str(line);
        }
    }
    Ok(out)
}

/// Standard base64, no padding tricks: a PEM body and nothing else.
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits: u32 = 0;
    let mut have = 0;
    let mut out = Vec::new();
    for byte in input.bytes() {
        if byte == b'=' || byte.is_ascii_whitespace() {
            continue;
        }
        let value = TABLE.iter().position(|c| *c == byte)? as u32;
        bits = (bits << 6) | value;
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push(((bits >> have) & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pem_bundle_yields_its_certificates() {
        let dir = std::env::temp_dir().join(format!("joy-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bundle.pem");
        // two blocks, the bodies are "Hi" and "Ho" base64-encoded
        std::fs::write(
            &path,
            "-----BEGIN CERTIFICATE-----\nSGk=\n-----END CERTIFICATE-----\n\
             -----BEGIN CERTIFICATE-----\nSG8=\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        let certs = certificates(Some(&path), None).unwrap();
        assert_eq!(certs, vec![b"Hi".to_vec(), b"Ho".to_vec()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_empty_bundle_is_an_error_and_not_an_empty_trust_store() {
        let dir = std::env::temp_dir().join(format!("joy-trust-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("empty.pem");
        std::fs::write(&path, "# nothing here\n").unwrap();
        assert!(certificates(Some(&path), None).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
