// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Migrations of the files joy writes for an AI tool. They run with the refresh
//! of each configured tool, in every checkout. Each is a date-prefixed `m_<yyyy_mm>_<slug>.rs`;
//! removal is deleting the module and its entries here.

mod m_2027_01_shared_instructions;

use std::path::Path;

use crate::error::JoyError;

/// What a former layout of `tool` left in the checkout at `root`.
pub fn pending(root: &Path, tool: &str) -> Vec<&'static str> {
    m_2027_01_shared_instructions::pending(root, tool)
}

/// Take away what [`pending`] names. Answers whether anything changed.
pub fn migrate(root: &Path, tool: &str) -> Result<bool, JoyError> {
    m_2027_01_shared_instructions::migrate(root, tool)
}

/// Whether `tool` was set up here in a former layout.
pub fn was_configured(root: &Path, tool: &str) -> bool {
    m_2027_01_shared_instructions::was_configured(root, tool)
}

/// Ignore entries for files of a former layout that a checkout may still hold.
pub fn leftover_gitignore_entries() -> &'static [(&'static str, &'static str)] {
    m_2027_01_shared_instructions::LEFTOVERS
}

/// Entries the managed `.gitignore` block carried before.
pub fn retired_gitignore_entries() -> &'static [&'static str] {
    m_2027_01_shared_instructions::RETIRED_ENTRIES
}

/// Generated instruction files of a former layout.
pub fn former_instruction_files() -> &'static [&'static str] {
    m_2027_01_shared_instructions::INSTRUCTION_FILES
}
