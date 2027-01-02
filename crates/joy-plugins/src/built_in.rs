// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The plugins that are part of joy.

/// A plugin of this joy; its maker is [`crate::signature::JOYINT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltIn {
    pub id: &'static str,
    pub module: &'static [u8],
    /// The README with its translations and the icon, by file name:
    /// `README.md`, `README.de.md`, `favicon.svg`, `favicon.png`.
    pub files: &'static [(&'static str, &'static [u8])],
}

impl BuiltIn {
    /// A file of the plugin, such as `README.md` or `favicon.png`.
    pub fn file(&self, name: &str) -> Option<&'static [u8]> {
        self.files
            .iter()
            .find_map(|(one, bytes)| (*one == name).then_some(*bytes))
    }
}

include!(concat!(env!("OUT_DIR"), "/built_in.rs"));

/// The built-in plugins, in the order they are asked.
pub fn built_in() -> &'static [BuiltIn] {
    BUILT_IN
}

pub fn is_built_in(id: &str) -> bool {
    BUILT_IN.iter().any(|plugin| plugin.id == id)
}
