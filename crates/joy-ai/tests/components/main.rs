// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The component tests of joy-ai: its interface driven in this process,
//! everything beyond it a mock or fixture. No started server, no network, no
//! built binary. One test target, `components`; each module is one subject.
//!
//! `just test-components` runs them with cargo-nextest, which gives every case
//! its own process, so a case may move process state (environment, working
//! directory, HOME).

// Nothing of the developer's shell and session reaches this binary.
joy_test_env::isolate!();

mod init_tool_identity;
mod lane_silence;
mod launcher_check;
mod saved_sessions;
mod session_mode_per_turn;
mod shared_instructions;
