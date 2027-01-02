// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The place plugins are installed from: `index.json` names them, and each file
//! lies at `<id>/<version>/<id>.wasm`. It is contacted only for a call of this
//! module.

use std::sync::Arc;
use std::time::Duration;

use joy_core::plugins::Error;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::net::Network;
use crate::servers::is_loopback;
use crate::version::{self, Mismatch};
use crate::{LoadError, Plugin};

pub const INDEX: &str = "index.json";
const ANSWERS_WITHIN: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub plugins: Vec<Offer>,
}

/// One plugin in its newest version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub id: String,
    pub name: String,
    /// One line on what the plugin does.
    pub summary: String,
    pub version: String,
    /// The interfaces the plugin needs, with their versions.
    pub needs: Vec<String>,
    /// The interfaces joy can ask it, with their versions.
    pub offers: Vec<String>,
    /// SHA-256 of the file in hex.
    pub sha256: String,
    /// The address of the file, seen from the index.
    pub url: String,
}

impl Offer {
    /// What a registry says about a module.
    pub fn of(module: &[u8]) -> Result<Offer, LoadError> {
        let manifest = Plugin::load(module)?.manifest().clone();
        let (needs, offers) = version::interfaces(module).ok_or(Mismatch::NoPlugin)?;
        Ok(Offer {
            url: format!("{0}/{1}/{0}.wasm", manifest.id, manifest.version),
            summary: manifest.summary,
            name: manifest.display,
            id: manifest.id,
            version: manifest.version,
            needs,
            offers,
            sha256: hex::encode(Sha256::digest(module)),
        })
    }

    /// Whether this joy can load the plugin.
    pub fn fits(&self) -> Result<(), Mismatch> {
        version::check(
            self.needs.iter().map(String::as_str),
            self.offers.iter().map(String::as_str),
        )
        .map(drop)
    }
}

pub struct Registry {
    address: String,
    network: Arc<Network>,
}

impl Registry {
    pub fn new(address: &str, network: Arc<Network>) -> Registry {
        Registry {
            address: address.trim_end_matches('/').to_string(),
            network,
        }
    }

    pub fn index(&self) -> Result<Index, Error> {
        serde_json::from_slice(&self.read(&format!("{}/{INDEX}", self.address))?).map_err(|e| {
            Error::Failed(format!(
                "{} has no readable list of plugins: {e}",
                self.address
            ))
        })
    }

    /// The plugin's file, which is what the index promised.
    pub fn module(&self, offer: &Offer) -> Result<Vec<u8>, Error> {
        offer
            .fits()
            .map_err(|e| Error::Unavailable(e.to_string()))?;
        let address = match offer.url.contains("://") {
            true => offer.url.clone(),
            false => format!("{}/{}", self.address, offer.url.trim_start_matches('/')),
        };
        let module = self.read(&address)?;
        if !hex::encode(Sha256::digest(&module)).eq_ignore_ascii_case(&offer.sha256) {
            return Err(Error::Failed(format!(
                "{address} is not the file the list of plugins names"
            )));
        }
        Ok(module)
    }

    fn read(&self, address: &str) -> Result<Vec<u8>, Error> {
        let uri: http::Uri = address
            .parse()
            .map_err(|_| Error::Invalid(format!("{address} is no address")))?;
        let secure = uri.scheme() == Some(&http::uri::Scheme::HTTPS);
        if !secure && !uri.host().is_some_and(is_loopback) {
            return Err(Error::Invalid(format!(
                "{address} is not encrypted; plugins are read over https"
            )));
        }
        let (status, body) = self
            .network
            .read(address, ANSWERS_WITHIN)
            .map_err(|e| Error::Unreachable(format!("{address} cannot be read: {e}")))?;
        match status {
            200..300 => Ok(body),
            _ => Err(Error::Failed(format!("{address} answered {status}"))),
        }
    }
}
