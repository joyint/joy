// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Joy BI: reports on milestones, pace and remaining work. The reports are
//! plain functions of the project's data, the time and the zone.

#[cfg(test)]
joy_test_env::isolate!();

#[cfg(any(target_arch = "wasm32", test))]
mod plugin;
pub mod project;
pub mod report;
pub mod time;
