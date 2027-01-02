// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

#![doc = include_str!("../README.md")]
#![deny(clippy::all)]

#[cfg(test)]
joy_test_env::isolate!();

#[doc(hidden)]
pub mod bindings;
pub mod http;
pub mod settings;
pub mod texts;

/// The output of a command.
pub mod nodes {
    pub use joy_model::nodes::*;

    /// A command's answer from its tree.
    pub fn to_json(node: &Node) -> String {
        serde_json::json!(node).to_string()
    }
}

/// The plugin's credentials, each for one address.
pub mod secrets {
    pub use crate::bindings::joy::secrets::secrets::*;
    pub use joy_model::forge_secrets::*;
}

pub use bindings::joy::types::types::Error;

pub use bindings::joy::config::config;
pub use bindings::joy::context::context;
pub use bindings::joy::exec::exec;
pub use bindings::joy::project::project;
pub use bindings::joy::storage::storage;
pub use bindings::joy::ui::ui;

/// What every plugin implements; export it with [`export_plugin!`].
pub mod plugin {
    pub use crate::bindings::plugin::exports::joy::plugin::plugin::{
        Argument, Command, Field, FieldScope, Guest as Plugin, Host, ItemRights, Manifest, Rights,
    };
    pub use crate::settings::{arg, command, global, project};

    /// Rights to start from.
    pub fn no_rights() -> Rights {
        Rights {
            hosts: Vec::new(),
            items: ItemRights::empty(),
            commands: Vec::new(),
            env: Vec::new(),
            vouches_identity: false,
        }
    }
}

/// Questions about a Git remote; export it with [`export_remote!`].
pub mod remote {
    pub use crate::bindings::remote::exports::joy::remote::remote::{
        Access, Account, Credential, Guest as Remote, MailAddress, Refusal, Release,
    };
}

/// Repositories on a server; export it with [`export_repositories!`].
pub mod repositories {
    pub use crate::bindings::repositories::exports::joy::repositories::repositories::{
        CreateRefusal, Details, Guest as Repositories, Repository,
    };
}

/// The regular call of the running app; export it with [`export_wake!`].
pub mod wake {
    pub use crate::bindings::wake::exports::joy::wake::wake::Guest as Wake;
}

pub use bindings::plugin::export_plugin;
pub use bindings::remote::export_remote;
pub use bindings::repositories::export_repositories;
pub use bindings::wake::export_wake;
