// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! `joy-forge`: the one connector binary, a `[[bin]]` of the package that
//! produces `joy`, so one archive and one sidecar per platform cover all three
//! forges. The forge is the first argument (`joy-forge github claims ...`);
//! `version` takes none.

// Nothing of the developer's shell and session reaches the unit tests of this
// crate.
#[cfg(test)]
joy_test_env::isolate!();

use joy_forge_net::cli::{self, Manifest};
use joy_forge_net::forge::Forge;

const MANIFEST: Manifest = Manifest {
    name: "joy-forge",
    version: env!("CARGO_PKG_VERSION"),
};

fn main() {
    let forges: Vec<&dyn Forge> = vec![&joy_github::FORGE, &joy_gitlab::FORGE, &joy_gitea::FORGE];
    std::process::exit(cli::run(&forges, &MANIFEST));
}
