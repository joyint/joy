// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Fills a registry's directory: `registry <directory> <module>...` signs every
//! module, puts it at its place and writes `index.json`. The seed of the
//! signing key is read in hex from `JOY_PLUGIN_SIGNING_KEY`. Without arguments
//! it prints the public half of that key.
//!
//! `registry --unsigned <directory> <module>...` lays out the modules as they
//! are and reads no key.

use std::path::Path;

use joy_crypt::identity::Keypair;
use joy_plugins::registry::{Index, Offer, INDEX};
use joy_plugins::signature;

const KEY: &str = "JOY_PLUGIN_SIGNING_KEY";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(("--unsigned", rest)) = args.split_first().map(|(a, rest)| (a.as_str(), rest)) {
        let (directory, modules) = rest.split_first().ok_or("name the directory")?;
        return fill(Path::new(directory), modules, |module| module);
    }
    let seed = std::env::var(KEY).map_err(|_| format!("{KEY} is not set"))?;
    let seed: [u8; 32] = hex::decode(seed.trim())
        .ok()
        .and_then(|seed| seed.try_into().ok())
        .ok_or_else(|| format!("{KEY} is not 32 bytes in hex"))?;
    let key = Keypair::from_seed(&seed);
    let Some((directory, modules)) = args.split_first() else {
        println!("{}", key.public_key().to_hex());
        return Ok(());
    };
    fill(Path::new(directory), modules, |module| {
        signature::sign(&module, &key)
    })
}

/// Puts every module at its place, as `finish` makes it, and writes the index.
fn fill(
    directory: &Path,
    modules: &[String],
    finish: impl Fn(Vec<u8>) -> Vec<u8>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut index = Index::default();
    for module in modules {
        let module = finish(std::fs::read(module)?);
        let offer = Offer::of(&module)?;
        let file = directory.join(&offer.url);
        std::fs::create_dir_all(file.parent().unwrap_or(directory))?;
        std::fs::write(&file, &module)?;
        println!("{} {}: {}", offer.id, offer.version, file.display());
        index.plugins.push(offer);
    }
    index.plugins.sort_by(|a, b| a.id.cmp(&b.id));
    std::fs::write(directory.join(INDEX), serde_json::to_vec_pretty(&index)?)?;
    Ok(())
}
