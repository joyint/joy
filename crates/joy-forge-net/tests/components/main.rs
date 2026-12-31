// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The component tests of joy-forge-net: its interface, driven in this process,
//! with everything beyond it a mock or a fixture. No started server, no
//! network, no built binary. One test target, `components`; each module is one
//! subject.
//!
//! `just test-components` runs them with cargo-nextest, which gives every case
//! a process of its own, so a case can move process state (the environment, the
//! working directory, HOME).

// Nothing of the developer's shell and session reaches this binary.
joy_test_env::isolate!();

mod proxy_refusal;
