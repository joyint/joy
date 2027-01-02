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

pub mod approval;
pub mod auth;
pub mod commands;
pub mod graph;
pub mod host;
pub mod mapping;
pub mod plan_link;
#[cfg(any(target_arch = "wasm32", test))]
mod plugin;
pub mod query;
pub mod store;
pub mod sync;
