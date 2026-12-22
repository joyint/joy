// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Hidden git merge driver entry point. Invoked by Git through the
//! `.gitattributes` block written by `joy init` / `joy onboard`. End
//! users do not run this directly; the subcommand is hidden from help.
//!
//! For plaintext YAML files the driver delegates to
//! [`joy_core::merge::merge_yaml_doc`], which always resolves to a
//! valid document.
//!
//! For Joy-encrypted blobs (JOYCRYPT magic) we never attempt a
//! field-level merge: the content is opaque ciphertext. Instead we
//! pick the side whose revision has the later commit timestamp (Git's
//! `%X` / `%Y` revision name placeholders, resolved via
//! `git log -1 --format=%ct`). When that information is unavailable we
//! default to the incoming side (`theirs`).

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Subcommand};

use joy_core::merge;

#[derive(Args)]
#[command(hide = true, about = "Internal: Git merge driver helpers")]
pub struct MergeArgs {
    #[command(subcommand)]
    command: MergeCommand,
}

#[derive(Subcommand)]
enum MergeCommand {
    /// Three-way YAML merge driver invoked by Git.
    Driver(DriverArgs),
}

#[derive(Args)]
struct DriverArgs {
    /// Common ancestor (Git's %O placeholder).
    #[arg(long)]
    base: PathBuf,
    /// Current side, will be overwritten with the merge result (Git's %A).
    #[arg(long)]
    current: PathBuf,
    /// Other side (Git's %B).
    #[arg(long)]
    other: PathBuf,
    /// Path of the file in the working tree, for diagnostics (Git's %P).
    #[arg(long, default_value = "")]
    path: String,
    /// Current side's revision name (Git's %X).
    #[arg(long, default_value = "")]
    ours_rev: String,
    /// Other side's revision name (Git's %Y).
    #[arg(long, default_value = "")]
    theirs_rev: String,
}

pub fn run(args: MergeArgs) -> Result<()> {
    match args.command {
        MergeCommand::Driver(a) => run_driver(a),
    }
}

fn run_driver(args: DriverArgs) -> Result<()> {
    let base_bytes = std::fs::read(&args.base)
        .with_context(|| format!("read base file {}", args.base.display()))?;
    let ours_bytes = std::fs::read(&args.current)
        .with_context(|| format!("read current file {}", args.current.display()))?;
    let theirs_bytes = std::fs::read(&args.other)
        .with_context(|| format!("read other file {}", args.other.display()))?;

    let any_encrypted = merge::is_joycrypt_blob(&base_bytes)
        || merge::is_joycrypt_blob(&ours_bytes)
        || merge::is_joycrypt_blob(&theirs_bytes);

    if any_encrypted {
        let chosen = pick_newer_encrypted(&args, ours_bytes, theirs_bytes);
        std::fs::write(&args.current, chosen)
            .with_context(|| format!("write merged result to {}", args.current.display()))?;
        return Ok(());
    }

    let base = String::from_utf8(base_bytes)
        .with_context(|| format!("base {} is not valid UTF-8", args.base.display()))?;
    let ours = String::from_utf8(ours_bytes)
        .with_context(|| format!("current {} is not valid UTF-8", args.current.display()))?;
    let theirs = String::from_utf8(theirs_bytes)
        .with_context(|| format!("other {} is not valid UTF-8", args.other.display()))?;

    // A writer file of the log (JOY-02FF-73): the longer side, or both
    // sides' lines united.
    if joy_core::event_log::files::is_writer_path(&args.path) {
        let merged = joy_core::event_log::files::merge_writer_file(&ours, &theirs);
        std::fs::write(&args.current, merged)
            .with_context(|| format!("write merged result to {}", args.current.display()))?;
        return Ok(());
    }

    let newer = item_id(&ours, &theirs).and_then(|id| newer_by_log(&args, &id));
    let merged = merge::merge_yaml_doc_with(&base, &ours, &theirs, newer).with_context(|| {
        format!(
            "merge {}",
            if args.path.is_empty() {
                args.current.display().to_string()
            } else {
                args.path.clone()
            }
        )
    })?;

    let merged = joy_core::items::merged_file_text(&args.path, merged);
    std::fs::write(&args.current, merged)
        .with_context(|| format!("write merged result to {}", args.current.display()))?;

    Ok(())
}

/// The `id` of an item file, from either side.
fn item_id(ours: &str, theirs: &str) -> Option<String> {
    [ours, theirs].iter().find_map(|text| {
        let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).ok()?;
        v.get("id")?.as_str().map(String::from)
    })
}

/// Which side changed the item last: the newest event about it in the
/// log each side's revision holds. An item file no longer says when it
/// changed (JOY-02FF-73).
fn newer_by_log(args: &DriverArgs, id: &str) -> Option<merge::Side> {
    let newest = |rev: &str| {
        joy_core::event_log::files::newest_event_at_rev(std::path::Path::new("."), rev, id)
    };
    merge::newer_side(
        newest(&args.ours_rev).as_deref(),
        newest(&args.theirs_rev).as_deref(),
    )
}

fn pick_newer_encrypted(args: &DriverArgs, ours: Vec<u8>, theirs: Vec<u8>) -> Vec<u8> {
    let our_t = joy_core::vcs::commit_unix_time(&args.ours_rev);
    let their_t = joy_core::vcs::commit_unix_time(&args.theirs_rev);
    let prefer_theirs = match (our_t, their_t) {
        (Some(o), Some(t)) => t >= o,
        _ => true,
    };
    if prefer_theirs {
        theirs
    } else {
        ours
    }
}
