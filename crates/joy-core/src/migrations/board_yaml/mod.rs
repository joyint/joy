// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Schema migrations for saved board YAML, like [`super::item_yaml`]: pure
//! on-read transforms between YAML parse and the typed model. The migrated form
//! persists when the board is next SAVED, never as a mass rewrite. Removing a
//! migration is deleting its module file and its line in [`apply`].

mod m_2026_12_board_title;

use serde_yaml_ng::Value;

/// Apply every board migration in order. Returns the (possibly migrated)
/// value and whether anything changed.
pub fn apply(value: Value) -> (Value, bool) {
    let mut changed = false;
    let (value, c) = m_2026_12_board_title::migrate(value);
    changed |= c;
    (value, changed)
}
