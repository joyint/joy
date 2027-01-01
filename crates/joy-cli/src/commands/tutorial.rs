// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use anyhow::Result;
use clap::Args;

// Canonical Tutorial: docs/user/Tutorial.md at the repo root. The in-crate copy
// crates/joy-cli/docs/user/Tutorial.md exists because `cargo package` cannot
// reach outside the crate. They must stay byte-identical; `just sync-tutorial`
// refreshes the copy and a unit test catches drift.
const TUTORIAL: &str = include_str!("../../docs/user/Tutorial.md");

#[derive(Args)]
pub struct TutorialArgs {
    /// Browse the tutorial via a chapter / subchapter menu (TTY only).
    #[arg(short = 'i', long)]
    interactive: bool,
}

pub fn run(args: TutorialArgs) -> Result<()> {
    // Rendering and interactive browsing live in joy_core::tutorial, shared by
    // every Joyint CLI.
    joy_core::tutorial::run_markdown(TUTORIAL, args.interactive, true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    /// The in-crate copy must stay byte-identical to the canonical
    /// docs/user/Tutorial.md. If this test fails, run `just sync-tutorial` from
    /// the repo root.
    #[test]
    fn in_crate_tutorial_matches_canonical() {
        let canonical = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/user/Tutorial.md"
        ));
        let shipped = super::TUTORIAL;
        assert_eq!(
            canonical, shipped,
            "crates/joy-cli/docs/user/Tutorial.md is out of sync with \
             docs/user/Tutorial.md. Run `just sync-tutorial`."
        );
    }
    /// The plugin of the chapter "Writing a Plugin" is the one under
    /// plugins/example/digest, which is built and tested.
    #[test]
    fn the_plugin_of_the_tutorial_is_the_built_example() {
        let source = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../plugins/example/digest/src/lib.rs"
        ));
        let lines = |text: &str| -> Vec<String> {
            let filled = text.lines().filter(|line| !line.trim().is_empty());
            filled.map(str::to_string).collect()
        };
        let shown: Vec<String> = super::TUTORIAL
            .split("```rust\n")
            .skip(1)
            .filter_map(|block| block.split("\n```").next())
            .flat_map(lines)
            .collect();
        let start = source.find("use joy_plugin_sdk").unwrap();
        assert_eq!(shown, lines(&source[start..]));
    }
}
