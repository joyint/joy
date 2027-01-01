// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugin of `plugins/example`, built for the tests of the plugin host.

#![deny(clippy::all)]

#[cfg(test)]
joy_test_env::isolate!();

/// The plugin's component.
pub const EXAMPLE: &[u8] = include_bytes!(env!("JOY_TEST_PLUGIN"));
