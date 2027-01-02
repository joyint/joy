// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugin against a Planner, a project and a machine in memory.

joy_test_env::isolate!();

mod approval;
mod encrypted;
mod machine;
mod parts;
mod plan;
mod planner;
mod sign_in;
mod standing;
mod sync;
mod wake;
