// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The libgit2 this binary links must speak https and ssh: every CLI contact
//! goes through it, and without the transports each answers "unsupported URL
//! protocol", which the classifier reads only as `error`. This is a property of
//! the LINKED library, asserted here because reading the manifest would pass
//! where cargo resolved the feature away.

/// joy's own binary is built from this crate, so the libgit2 a test
/// binary links is the one `joy` links: same workspace, same unified
/// feature set for git2.
#[test]
fn the_cli_links_a_libgit2_that_can_reach_a_forge() {
    let version = git2::Version::get();
    assert!(
        version.https(),
        "libgit2 was built without a TLS backend, so every https remote answers \
         'unsupported URL protocol' (joy-cli must enable joy-core/forge-net)"
    );
    assert!(
        version.ssh(),
        "libgit2 was built without libssh2, so every ssh remote answers \
         'unsupported URL protocol' (joy-cli must enable joy-core/forge-net)"
    );
}

/// joy-core's own transport probe agrees with the linked library.
#[test]
fn the_engine_agrees_that_the_transports_are_there() {
    assert!(
        joy_core::vcs::forge::transports_available(),
        "joy-core reports no network transports in a joy-cli build"
    );
}
