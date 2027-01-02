// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugin host: loads WebAssembly plugins, holds them to what a person
//! allowed, and gives them what they may use. The interfaces are the WIT files
//! in `wit/`.
//!
//! - [`Plugin`] is a loaded module; [`Scope`] is what one call may use.
//! - [`services`] are the traits a host supplies, `local` their implementations
//!   for the person's own machine, behind the feature `keychain`.
//! - [`Remotes`] answers joy-core's questions with the plugins a [`Hosting`]
//!   names.

#![deny(clippy::all)]

#[cfg(test)]
joy_test_env::isolate!();

mod adapter;
mod bindings;
pub mod built_in;
mod cache;
#[cfg(feature = "keychain")]
pub mod local;
pub mod net;
pub mod package;
mod plugin;
pub mod registry;
pub mod rights;
mod runtime;
mod servers;
pub mod services;
pub mod signature;
mod state;
pub mod text;
mod version;

pub use adapter::{Hosting, Remotes};
pub use net::{Network, Policy};
pub use plugin::{
    Argument, BuiltIn, Command, Field, FieldScope, LoadError, Manifest, Plugin, PluginState, Scope,
    Word,
};
pub use version::{Mismatch, Parts};
