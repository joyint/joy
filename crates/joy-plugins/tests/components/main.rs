// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugin host with the plugin of `plugins/example`.

mod calls;
mod host;
mod library;
mod machine;
mod network;
mod questions;
mod registry;

joy_test_env::isolate!();
