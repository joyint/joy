// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Puts the built-in plugins into the crate: the finished modules in
//! `embedded/`, and in joy's repository without them freshly built ones.

use std::fmt::Write;
use std::path::{Path, PathBuf};

const BUILT_IN: &[&str] = &["github", "gitlab", "gitea"];

fn main() {
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo names the crate"));
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo names the output directory"));
    let embedded = here.join("embedded");
    let plugins = here.join("../../plugins");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", embedded.display());

    let missing: Vec<&str> = BUILT_IN
        .iter()
        .copied()
        .filter(|id| !embedded.join(format!("{id}.wasm")).is_file())
        .collect();
    let built = if missing.is_empty() {
        Vec::new()
    } else {
        assert!(
            plugins.join("Cargo.toml").is_file(),
            "embedded/ holds no module for {missing:?}"
        );
        build(&plugins, &missing, &out)
    };

    let mut list = String::from("static BUILT_IN: &[BuiltIn] = &[\n");
    for id in BUILT_IN {
        let module = match missing.contains(id) {
            false => embedded.join(format!("{id}.wasm")),
            true if built.contains(id) => out.join(format!("wasm32-wasip2/release/{id}.wasm")),
            true => continue,
        };
        writeln!(
            list,
            "    BuiltIn {{ id: {id:?}, module: include_bytes!({module:?}) }},"
        )
        .expect("a string takes text");
    }
    list.push_str("];\n");
    std::fs::write(out.join("built_in.rs"), list).expect("the output directory is writable");
}

/// Builds the plugins whose crates are there and answers which.
fn build<'a>(plugins: &Path, ids: &[&'a str], out: &Path) -> Vec<&'a str> {
    for part in [
        "Cargo.toml",
        "Cargo.lock",
        "sdk",
        "forge",
        "../crates/joy-model/src",
    ] {
        println!("cargo:rerun-if-changed={}", plugins.join(part).display());
    }
    let (there, absent): (Vec<&str>, Vec<&str>) = ids
        .iter()
        .partition(|id| plugins.join(id).join("Cargo.toml").is_file());
    for id in &absent {
        println!("cargo:warning=joy is built without the plugin {id}: plugins/{id} is missing");
    }
    if there.is_empty() {
        return there;
    }

    // What the outer cargo sets for its own target does not fit this one.
    let mut cargo = joy_process::command(std::env::var("CARGO").expect("cargo names itself"));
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
    cargo.args([
        "build",
        "--release",
        "--locked",
        "--target",
        "wasm32-wasip2",
    ]);
    for id in &there {
        println!("cargo:rerun-if-changed={}", plugins.join(id).display());
        cargo.args(["--package", id]);
    }
    let done = cargo
        .arg("--target-dir")
        .arg(out)
        .arg("--manifest-path")
        .arg(plugins.join("Cargo.toml"))
        .status()
        .expect("cargo runs");
    assert!(
        done.success(),
        "the built-in plugins were not built; `rustup target add wasm32-wasip2` adds the target"
    );
    there
}
