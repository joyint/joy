// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Puts the built-in plugins into the crate: the finished modules in
//! `embedded/`, and in joy's repository without them freshly built ones. Their
//! README, translations and icon come from `plugins/<id>/` in joy's repository
//! and from `embedded/<id>/` in the published crate.

use std::fmt::Write;
use std::path::{Path, PathBuf};

const BUILT_IN: &[&str] = &["github", "gitlab", "gitea", "bi"];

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
    if !missing.is_empty() {
        assert!(
            plugins.join("Cargo.toml").is_file(),
            "embedded/ holds no module for {missing:?}"
        );
        build(&plugins, &missing, &out);
    }

    let mut list = String::from("static BUILT_IN: &[BuiltIn] = &[\n");
    for id in BUILT_IN {
        let module = match missing.contains(id) {
            false => embedded.join(format!("{id}.wasm")),
            true => out.join(format!("wasm32-wasip2/release/{id}.wasm")),
        };
        let mut files = String::new();
        for (name, path) in files_of(id, &embedded, &plugins) {
            write!(files, "({name:?}, include_bytes!({path:?}) as &[u8]), ")
                .expect("a string takes text");
        }
        writeln!(
            list,
            "    BuiltIn {{ id: {id:?}, module: include_bytes!({module:?}), files: &[{files}] }},"
        )
        .expect("a string takes text");
    }
    list.push_str("];\n");
    std::fs::write(out.join("built_in.rs"), list).expect("the output directory is writable");
}

/// The README, its translations and the icon of a plugin, by their names.
fn files_of(id: &str, embedded: &Path, plugins: &Path) -> Vec<(String, PathBuf)> {
    let own = plugins.join(id);
    let dir = match own.join("README.md").is_file() {
        true => own,
        false => embedded.join(id),
    };
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(name, path)| {
            path.is_file()
                && (name.starts_with("README") && name.ends_with(".md")
                    || ["favicon.svg", "favicon.png"].contains(&name.as_str()))
        })
        .collect();
    files.sort();
    files
}

fn build(plugins: &Path, ids: &[&str], out: &Path) {
    for part in [
        "Cargo.toml",
        "Cargo.lock",
        "sdk",
        "forge",
        "../crates/joy-model/src",
    ] {
        println!("cargo:rerun-if-changed={}", plugins.join(part).display());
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
    for id in ids {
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
}
