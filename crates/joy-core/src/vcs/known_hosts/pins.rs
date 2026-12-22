// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The host keys the three public forges publish, compiled into joy
//! from `data/pinned_keys.json`.
//!
//! Each pin holds full key blobs, not fingerprints, because a
//! fingerprint cannot answer "is THIS the key" without the key. Every
//! blob carries the fingerprint its forge publishes and the page that
//! publishes it.
//!
//! A pin is consulted only where no known_hosts file holds any line for
//! the host, and only for the hosts it names; a known_hosts line always
//! wins. A key that does not match its pin is refused with a sentence
//! that names the forge's fingerprint page and says that updating joy
//! helps if the forge rotated its key. `just check-host-key-pins` takes
//! the keys off the forges again and checks them against the pages they
//! publish; the offline half of the same check is the unit test
//! `pins_match_the_published_fingerprints`.

use std::sync::OnceLock;

use serde::Deserialize;

/// The pins, compiled into this binary.
const PINNED: &str = include_str!("../../../data/pinned_keys.json");

/// One published key of one host.
#[derive(Debug, Deserialize)]
pub struct PinnedKey {
    /// The known_hosts spelling of the type (`ssh-ed25519`).
    #[serde(rename = "type")]
    pub key_type: String,
    /// The key blob, base64 as the forge publishes it.
    pub key: String,
    /// The fingerprint the forge publishes for that blob.
    pub fingerprint: String,
}

impl PinnedKey {
    /// The raw blob this pin holds.
    pub fn blob(&self) -> Option<Vec<u8>> {
        super::decode_base64(&self.key)
    }
}

/// One pinned host.
#[derive(Debug, Deserialize)]
pub struct PinnedHost {
    pub host: String,
    /// The endpoint the build step scans. A pin is found by host NAME
    /// and not by port: the two GitHub names and the two GitLab names
    /// serve the same keys, and a known_hosts line still wins over a
    /// pin whatever the port is.
    pub port: u16,
    /// The forge's own name, for the sentence a person reads.
    pub forge: String,
    /// The URL the blobs were taken from.
    pub source: String,
    /// The page the forge publishes the fingerprints on, which is what
    /// a refusal sentence sends a person to.
    pub published_at: String,
    /// The day the blobs were taken and checked against that page,
    /// `YYYY-MM-DD`. A pin whose date is old is not wrong, but it is
    /// the first thing to look at when a contact starts failing.
    #[serde(default)]
    pub taken: String,
    /// Whatever a reader of the file needs to know about this one
    /// entry, for instance that Codeberg publishes no blobs.
    #[serde(default)]
    pub note: Option<String>,
    pub keys: Vec<PinnedKey>,
}

#[derive(Debug, Deserialize)]
struct PinData {
    hosts: Vec<PinnedHost>,
}

/// Every pin this joy holds.
pub fn all() -> &'static [PinnedHost] {
    static ALL: OnceLock<Vec<PinnedHost>> = OnceLock::new();
    ALL.get_or_init(|| hosts_in(PINNED, "data/pinned_keys.json"))
        .as_slice()
}

/// The pin a contact may consult for one host, or nothing. A known_hosts
/// line always wins over it, and it is asked only where no file holds
/// any line for the host.
pub fn consulted_for(host: &str) -> Option<&'static PinnedHost> {
    find(all(), host)
}

/// The hosts the pin data names. Data joy cannot read leaves it with no
/// pins rather than refusing every contact; the unit tests catch it.
pub(super) fn hosts_in(text: &str, origin: &str) -> Vec<PinnedHost> {
    match serde_json::from_str::<PinData>(text) {
        Ok(file) => file.hosts,
        Err(e) => {
            tracing::error!(origin, error = %e, "the pinned host keys could not be read");
            Vec::new()
        }
    }
}

fn find<'a>(hosts: &'a [PinnedHost], host: &str) -> Option<&'a PinnedHost> {
    let host = host.trim_end_matches('.');
    hosts.iter().find(|pin| pin.host.eq_ignore_ascii_case(host))
}
