// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The component tests of joy-ai: its interface, driven in this process,
//! with everything beyond it a mock or a fixture of test code. No
//! infrastructure: no started server, no network, no built binary. One
//! test target, `components`; each module below is one subject.
//!
//! `just test-components` runs them with cargo-nextest, which gives every
//! case a process of its own: that is what lets a case move process
//! state (the environment, the working directory, HOME).

// Nothing of the developer's shell and session reaches this binary
// (JOY-02BB-C7).
joy_test_env::isolate!();

mod init_tool_identity;
mod lane_silence;
mod launcher_check;
mod session_mode_per_turn;
