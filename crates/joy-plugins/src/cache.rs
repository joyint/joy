// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Translated modules, kept so that a start does not translate them again.
//! Losing one costs only the time to translate it.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use joy_core::util::private_file;
use sha2::{Digest, Sha256};
use wasmtime::component::Component;
use wasmtime::Engine;

use crate::runtime::Runtime;

const UNUSED_KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

pub(crate) fn component(runtime: &Runtime, bytes: &[u8]) -> wasmtime::Result<Component> {
    let Some(dir) = dir() else {
        return Component::from_binary(&runtime.engine, bytes);
    };
    let path = dir.join(name(bytes, &runtime.engine));
    if let Some(component) = read(runtime, &path) {
        return Ok(component);
    }
    let component = Component::from_binary(&runtime.engine, bytes)?;
    if let Err(error) = write(&dir, &path, &component) {
        tracing::debug!(%error, "translated plugin not kept");
    }
    Ok(component)
}

fn dir() -> Option<PathBuf> {
    Some(
        joy_core::store::cache_base_dir()?
            .join("joy")
            .join("plugins"),
    )
}

/// By the module's content, the version of Wasmtime and what it translates for.
fn name(bytes: &[u8], engine: &Engine) -> String {
    let mut made_for = DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut made_for);
    let content = hex::encode(Sha256::digest(bytes));
    format!("{content}-{:016x}.cwasm", made_for.finish())
}

fn read(runtime: &Runtime, path: &Path) -> Option<Component> {
    if !is_ours(path) {
        return None;
    }
    // SAFETY: the file was written by `write` into a directory only this person
    // may write to, which `is_ours` has checked.
    match unsafe { Component::deserialize_file(&runtime.engine, path) } {
        Ok(component) => {
            if let Ok(file) = std::fs::File::open(path) {
                let _ = file.set_modified(SystemTime::now());
            }
            Some(component)
        }
        Err(error) => {
            tracing::debug!(%error, "translated plugin is built again");
            None
        }
    }
}

/// Whether the file and its directory belong to this person and nobody else may
/// write them.
#[cfg(unix)]
fn is_ours(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let me = rustix::process::geteuid().as_raw();
    let mine = |path: &Path| {
        path.symlink_metadata()
            .ok()
            .filter(|found| found.uid() == me && found.mode() & 0o022 == 0 && !found.is_symlink())
    };
    path.parent().and_then(mine).is_some_and(|dir| dir.is_dir())
        && mine(path).is_some_and(|file| file.is_file())
}

#[cfg(not(unix))]
fn is_ours(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|file| file.is_file())
}

fn write(dir: &Path, path: &Path, component: &Component) -> wasmtime::Result<()> {
    let code = component.serialize()?;
    private_file::create_private_dir_all(dir)?;
    private_file::write_private(path, &code)?;
    remove_unused(dir);
    Ok(())
}

fn remove_unused(dir: &Path) {
    let Ok(files) = std::fs::read_dir(dir) else {
        return;
    };
    for file in files.flatten() {
        let unused = file
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > UNUSED_KEPT);
        if unused {
            let _ = std::fs::remove_file(file.path());
        }
    }
}
