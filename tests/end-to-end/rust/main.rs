// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The end-to-end tests of joy written in Rust (`just test-end-to-end`).
//!
//! - `joy`: the shipped binaries, `joy` and `joy-forge`, built in the
//!   release profile with their default features, started from outside
//!   the way a person starts them. A fake forge on the loopback
//!   interface, a pseudo terminal or a fixture project is harness: test
//!   code the product talks to, never a part of it.
//! - `network`: joy's forge contact (libgit2's transport, the connector's
//!   HTTP client, the proxy, the OAuth doors) against servers these tests
//!   start on the loopback interface.
//! - `live`: cases that contact a real third-party service.
//!
//! `just test-end-to-end` runs them with cargo-nextest, which gives every
//! case a process of its own. The binaries are found in the release target directory
//! ([`product::bin`]); a missing one fails the case and names the
//! recipe that builds it.

// Nothing of the developer's shell and session reaches this binary
// (JOY-02BB-C7).
joy_test_env::isolate!();

mod product;

mod joy {
    pub mod process_list;

    mod act_as_named_member;
    mod auth_gate;
    mod auth_gate_terminal;
    mod chat_access;
    mod chat_from_before;
    mod cmd;
    mod forge_command;
    mod forge_connector;
    mod forge_keeps_off_the_keychain;
    mod forge_sign_in;
    mod founder_identity;
    mod founder_terminal;
    mod hooks_chain;
    mod identity_call_sites;
    mod joy_commits;
    mod member_fixtures;
    mod old_project_data_terminal;
    mod passphrase_meter_terminal;
    mod secrets_stay_out_of_children;
    mod without_git;
}

mod network {
    mod chat_sync_offline;
    mod clone_config_environment;
    mod clone_depth_and_progress;
    mod forge_request_budget;
    mod forge_twin_push;
    mod gitea_rest_against_fake;
    mod github_rest_against_fake;
    mod gitlab_rest_against_fake;
    mod proxy_basic_auth;
    mod proxy_used;
    mod sign_in_against_fakes;
    mod silent_forge;
}

mod live {
    mod copilot_launches_live;
}
