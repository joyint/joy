// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The configuration of a plugin in one place: one short line per setting,
//! each saying whether it is global or belongs to the project. Joy keeps the
//! value where that says, and reads it from there; the plugin only names the
//! key. The labels come from `texts.json`.
//!
//! ```ignore
//! fn settings() -> Vec<Field> {
//!     settings![
//!         global("client-id").per_server(),
//!         global("interval").number().personal(),
//!         project("plan").personal(),
//!     ]
//! }
//! // later, for any of them:
//! let plan = joy_plugin_sdk::config::get("plan");
//! ```

use std::marker::PhantomData;

use crate::plugin::{Argument, BuiltIn, Command, Field, FieldScope};
use crate::texts::Texts;

#[doc(hidden)]
pub enum Global {}
#[doc(hidden)]
pub enum Project {}
#[doc(hidden)]
pub enum PerServer {}

/// One setting. `Setting<Global>` may also be [`per_server`](Setting::per_server);
/// a project setting cannot be.
pub struct Setting<Kind> {
    field: Field,
    _kind: PhantomData<Kind>,
}

fn setting<Kind>(key: &str, scope: FieldScope) -> Setting<Kind> {
    Setting {
        field: Field {
            key: key.to_string(),
            label: String::new(),
            kind: "text".to_string(),
            scope,
            personal: false,
            per_server: false,
            required: false,
            secret: false,
            default_value: None,
            built_in: Vec::new(),
        },
        _kind: PhantomData,
    }
}

/// A setting of the machine, the same in every project.
pub fn global(key: &str) -> Setting<Global> {
    setting(key, FieldScope::Global)
}

/// A setting of the project, shared through Git.
pub fn project(key: &str) -> Setting<Project> {
    setting(key, FieldScope::Project)
}

impl<Kind> Setting<Kind> {
    pub fn text(mut self) -> Self {
        self.field.kind = "text".into();
        self
    }

    pub fn number(mut self) -> Self {
        self.field.kind = "number".into();
        self
    }

    pub fn bool(mut self) -> Self {
        self.field.kind = "bool".into();
        self
    }

    /// One of the values [`Plugin::choices`](crate::plugin::Plugin::choices) offers.
    pub fn choice(mut self) -> Self {
        self.field.kind = "choice".into();
        self
    }

    /// A web address; joy opens the network to it.
    pub fn address(mut self) -> Self {
        self.field.kind = "address".into();
        self
    }

    /// Each person may set a value of their own, which is never shared.
    pub fn personal(mut self) -> Self {
        self.field.personal = true;
        self
    }

    pub fn required(mut self) -> Self {
        self.field.required = true;
        self
    }

    /// Never shown, never stored as a setting: joy asks for it and keeps it
    /// with the person's secrets.
    pub fn secret(mut self) -> Self {
        self.field.secret = true;
        self
    }

    /// Holds everywhere, on a platform too. A built-in value holds on a computer
    /// only.
    pub fn default(mut self, value: &str) -> Self {
        self.field.default_value = Some(value.to_string());
        self
    }

    /// The field with its label, which `texts` holds under the key.
    pub fn into_field(self, texts: &Texts) -> Field {
        Field {
            label: texts.setting(&self.field.key),
            ..self.field
        }
    }
}

impl Setting<Global> {
    /// The value belongs to one server of the plugin's list.
    pub fn per_server(mut self) -> Setting<PerServer> {
        self.field.per_server = true;
        Setting {
            field: self.field,
            _kind: PhantomData,
        }
    }

    /// The value that comes with the plugin, for a computer where the person
    /// set none. Joy resolves it; the plugin just asks for the key.
    pub fn built_in(mut self, value: &str) -> Self {
        self.field.built_in.push(BuiltIn {
            address: None,
            value: value.to_string(),
        });
        self
    }
}

impl Setting<PerServer> {
    /// The value that comes with the plugin for one known server, for a
    /// computer where the person set none.
    pub fn built_in_for(mut self, address: &str, value: &str) -> Self {
        self.field.built_in.push(BuiltIn {
            address: Some(address.to_string()),
            value: value.to_string(),
        });
        self
    }
}

/// What a setting of either kind turns into; [`settings!`] takes both.
pub trait Declared {
    fn declared(self, texts: &Texts) -> Field;
}

impl<Kind> Declared for Setting<Kind> {
    fn declared(self, texts: &Texts) -> Field {
        self.into_field(texts)
    }
}

/// The plugin's settings, labelled from its `texts.json`, or from `texts` where
/// they are named first: `settings![texts; global("a")]`.
#[macro_export]
macro_rules! settings {
    ($texts:expr; $($setting:expr),* $(,)?) => {{
        let texts = $texts;
        ::std::vec![$($crate::settings::Declared::declared($setting, texts)),*]
    }};
    ($($setting:expr),* $(,)?) => {
        $crate::settings![$crate::texts!(); $($setting),*]
    };
}

/// One argument of a command. It is no setting and has no scope.
pub struct Arg(Argument);

pub fn arg(key: &str) -> Arg {
    Arg(Argument {
        key: key.to_string(),
        label: String::new(),
        kind: "text".to_string(),
        required: false,
        secret: false,
        default_value: None,
    })
}

impl Arg {
    pub fn number(mut self) -> Self {
        self.0.kind = "number".into();
        self
    }

    pub fn bool(mut self) -> Self {
        self.0.kind = "bool".into();
        self
    }

    pub fn choice(mut self) -> Self {
        self.0.kind = "choice".into();
        self
    }

    /// A web address; joy opens the network to it.
    pub fn address(mut self) -> Self {
        self.0.kind = "address".into();
        self
    }

    pub fn required(mut self) -> Self {
        self.0.required = true;
        self
    }

    pub fn secret(mut self) -> Self {
        self.0.secret = true;
        self
    }

    pub fn default(mut self, value: &str) -> Self {
        self.0.default_value = Some(value.to_string());
        self
    }
}

/// A command with its summary and the labels of its arguments from `texts`.
pub fn command(texts: &Texts, name: &str, args: Vec<Arg>) -> Command {
    Command {
        name: name.to_string(),
        summary: texts.command(name),
        args: args
            .into_iter()
            .map(|Arg(argument)| Argument {
                label: texts.arg(name, &argument.key),
                ..argument
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXTS: &str = r#"{ "settings": { "client-id": "Client ID", "plan": "Plan" },
        "commands": { "sync": { "summary": "Sync", "args": { "plan": "The plan" } } } }"#;

    #[test]
    fn a_setting_is_one_line_and_knows_its_kind() {
        let texts = Texts::new(TEXTS);
        let id = global("client-id").per_server().secret().into_field(&texts);
        assert_eq!(id.scope, FieldScope::Global);
        assert!(id.per_server && id.secret && !id.personal);
        assert_eq!(id.label, "Client ID");
        let plan = project("plan").number().personal().into_field(&texts);
        assert_eq!(
            (plan.scope, plan.kind.as_str()),
            (FieldScope::Project, "number")
        );
        assert!(plan.personal && !plan.per_server);
    }

    #[test]
    fn an_argument_has_no_scope_and_a_label_from_its_command() {
        let sync = command(
            &Texts::new(TEXTS),
            "sync",
            vec![arg("plan").choice().required()],
        );
        assert_eq!(sync.summary, "Sync");
        assert_eq!(sync.args[0].label, "The plan");
        assert!(sync.args[0].required);
    }
}
