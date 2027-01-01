// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! MS Planner: keeps the items of a Joy project and the tasks of one Planner
//! plan the same, in both directions. The README says what maps to what.
//!
//! Everything here is plain Rust on top of [`host::Host`], what joy offers a
//! plugin.

#![deny(clippy::all)]

#[cfg(test)]
joy_test_env::isolate!();

pub mod auth;
pub mod commands;
pub mod graph;
pub mod host;
pub mod mapping;
#[cfg(target_arch = "wasm32")]
mod plugin;
pub mod store;
pub mod sync;

/// The plugin's own description, shown by joy.
pub const README: &str = include_str!("../README.md");
