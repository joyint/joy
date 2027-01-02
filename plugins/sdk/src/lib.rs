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
        Argument, BuiltIn, Command, Field, FieldScope, Guest as Plugin, Host, ItemRights, Manifest,
        Rights,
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

/// How the plugin stands for the open project; export it with
/// [`export_state!`]. `ready("All is fine.")` and the other words below are all
/// a plugin writes.
pub mod state {
    pub use crate::bindings::state::exports::joy::state::state::{
        Guest as State, PluginState, Word,
    };

    fn said(word: Word, sentence: &str) -> PluginState {
        PluginState {
            word,
            sentence: sentence.to_string(),
            nodes: None,
            command: None,
        }
    }

    pub fn ready(sentence: &str) -> PluginState {
        said(Word::Ready, sentence)
    }

    /// `command` is one of the plugin's own commands that signs in.
    pub fn needs_sign_in(sentence: &str, command: &str) -> PluginState {
        PluginState {
            command: Some(command.to_string()),
            ..said(Word::NeedsSignIn, sentence)
        }
    }

    pub fn pending(sentence: &str) -> PluginState {
        said(Word::Pending, sentence)
    }

    pub fn unknown(sentence: &str) -> PluginState {
        said(Word::Unknown, sentence)
    }

    /// The state with output nodes shown below its sentence.
    pub fn with_nodes(state: PluginState, nodes: &crate::nodes::Node) -> PluginState {
        PluginState {
            nodes: Some(crate::nodes::to_json(nodes)),
            ..state
        }
    }
}

pub use bindings::plugin::export_plugin;
pub use bindings::remote::export_remote;
pub use bindings::repositories::export_repositories;
pub use bindings::state::export_state;
pub use bindings::wake::export_wake;
