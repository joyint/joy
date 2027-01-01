// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugin host with the plugin of `plugins/example`.

mod calls;
mod host;
mod network;
mod questions;

joy_test_env::isolate!();
