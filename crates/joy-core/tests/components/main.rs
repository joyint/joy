// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The component tests of joy-core: its interface driven in this process,
//! everything beyond it a mock or fixture. No started server, no network, no
//! built binary. One test target, `components`; each module is one subject.
//! `just test-components` runs them with cargo-nextest, one process per case,
//! so a case can move process state (environment, working directory, HOME).

// Nothing of the developer's shell and session reaches this binary.
joy_test_env::isolate!();

mod acting_member;
mod ca_locations_linux;
mod commit_msg_rule;
mod commit_signature;
mod credential_helper_no_git;
mod delegated_host;
mod forge_contact_says_its_wait;
mod forge_plugin_runner;
mod found_identity;
mod founder_alias_guard;
mod founder_identity;
mod git_config_nosystem;
mod member_field_lint;
mod platform_state_dir;
mod plugin_member;
mod plugin_project_access;
mod publish_order;
mod remote_plugin;
mod resolve_identity_order;
mod ssh_chain_from_home;
mod ssh_config_alias;
mod ssh_proxy_command;
