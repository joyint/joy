// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Builds `plugins/example` for `wasm32-wasip2`.

use std::path::Path;
use std::process::Command;

fn main() {
    let here = std::env::var("CARGO_MANIFEST_DIR").expect("cargo names the crate");
    let out = std::env::var("OUT_DIR").expect("cargo names the output directory");
    let plugins = Path::new(&here).join("../../plugins");
    for part in ["Cargo.toml", "Cargo.lock", "sdk", "example"] {
        println!("cargo:rerun-if-changed={}", plugins.join(part).display());
    }
    println!(
        "cargo:rerun-if-changed={}",
        plugins.join("../crates/joy-model/src").display()
    );

    // What the outer cargo sets for its own target does not fit this one.
    let mut cargo = Command::new(std::env::var("CARGO").expect("cargo names itself"));
    for name in [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_TARGET",
        "CARGO_TARGET_DIR",
        "LLVM_PROFILE_FILE",
    ] {
        cargo.env_remove(name);
    }
    let built = cargo
        .args(["build", "--release", "--locked", "--package", "example"])
        .args(["--target", "wasm32-wasip2", "--target-dir", &out])
        .arg("--manifest-path")
        .arg(plugins.join("Cargo.toml"))
        .status()
        .expect("cargo runs");
    assert!(
        built.success(),
        "the example plugin was not built; `rustup target add wasm32-wasip2` adds the target"
    );
    println!("cargo:rustc-env=JOY_TEST_PLUGIN={out}/wasm32-wasip2/release/example.wasm");
}
