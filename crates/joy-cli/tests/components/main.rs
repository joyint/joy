// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Component tests of joy-cli: its interface driven in this process, everything
//! beyond it a mock or fixture; no server, network or built binary. One target,
//! `components`, one module per subject. `just test-components` runs them with
//! cargo-nextest, one process per case, so a case may change process state
//! (environment, working directory, HOME).

// Nothing of the developer's shell and session reaches this binary.
joy_test_env::isolate!();

mod forge_net;
