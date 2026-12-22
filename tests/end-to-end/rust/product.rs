// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Where the product under test is: the release build of this
//! workspace, which `just test-end-to-end` makes before it runs a case.

use std::path::PathBuf;

/// The shipped binary `name` (`joy`, `joy-forge`) of the release build.
/// A case that finds none fails here and says how to build it: an
/// end-to-end test never falls back to another joy.
pub fn bin(name: &str) -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    let path = target
        .join("release")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    assert!(
        path.is_file(),
        "{} is not built; `just test-end-to-end` builds the release binaries before it runs",
        path.display()
    );
    path
}
