// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Component tests of joy-test-env: its interface in this process, everything
//! beyond it a mock or fixture; no server, network or built binary. One target
//! `components`, one subject per module.
//!
//! `just test-components` runs them with cargo-nextest, a process per case, so
//! a case can move process state (environment, working directory, HOME).

joy_test_env::isolate!();

mod isolate_before_the_first_case;
