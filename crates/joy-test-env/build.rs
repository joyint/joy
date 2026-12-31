// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Writes the forge CLI stand-ins (`gh`, `glab`, `tea`) a test finds instead of
//! the person's own, each installed and knowing nobody. Written once at build
//! time into OUT_DIR, so tests create nothing and never write the same file.
//!
//! Unix only: on Windows the directory stays empty and a test still finds the
//! person's CLI.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let dir =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("forge-clis");
    std::fs::create_dir_all(&dir).expect("the directory of the forge CLI stand-ins");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in ["gh", "glab", "tea"] {
            let path = dir.join(name);
            std::fs::write(
                &path,
                "#!/bin/sh\n# A forge CLI that is installed and signed in nowhere (JOY-02BB-C7).\nexit 1\n",
            )
            .expect("a forge CLI stand-in");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("an executable forge CLI stand-in");
        }
    }
    println!("cargo:rustc-env=JOY_TEST_ENV_FORGE_CLIS={}", dir.display());
}
