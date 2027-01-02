// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugins that are part of joy, run by the host on a machine with an empty
//! home, against a server in this process.

joy_test_env::isolate!();

mod desk;
mod gitea;
mod github;
mod gitlab;
mod hostile;
mod takeover;
