// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The end-to-end tests of joy written in Rust (`just test-end-to-end`).
//!
//! - `joy`: the shipped binary `joy`, built in the release profile with default
//!   features and started from outside as a person starts it. A fake forge on
//!   loopback, a pseudo terminal or a fixture project is harness, never part of
//!   the product.
//! - `network`: joy's forge contact (libgit2's transport, the proxy) against
//!   servers these tests start on loopback.
//! - `live`: cases that contact a real third-party service.
//!
//! `just test-end-to-end` runs them with cargo-nextest, which gives every case
//! its own process. The binary is found in the release target directory
//! ([`product::bin`]); a missing one fails the case and names the recipe that
//! builds it.

// Nothing of the developer's shell and session reaches this binary.
joy_test_env::isolate!();

mod product;

mod joy {
    mod act_as_named_member;
    mod auth_gate;
    mod auth_gate_terminal;
    mod chat_access;
    mod chat_from_before;
    mod cmd;
    mod founder_identity;
    mod founder_terminal;
    mod hooks_chain;
    mod identity_call_sites;
    mod joy_commits;
    mod member_fixtures;
    mod old_project_data_terminal;
    mod passphrase_meter_terminal;
    mod secrets_stay_out_of_children;
    mod sign_in_keeps_off_the_keychain;
    mod without_git;
}

mod network {
    mod chat_sync_offline;
    mod clone_config_environment;
    mod clone_depth_and_progress;
    mod forge_request_budget;
    mod forge_twin_push;
    mod proxy_basic_auth;
    mod silent_forge;
}

mod live {
    mod copilot_launches_live;
}
