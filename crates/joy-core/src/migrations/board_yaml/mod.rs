// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Schema migrations for saved board YAML, mirroring [`super::item_yaml`]:
//! pure on-read transforms applied between YAML parse and the strict
//! typed model. The migrated form persists when the board is next SAVED
//! (`boards::save_board` serializes the current schema), never as a mass
//! rewrite. Removing a migration once its window closes is one step:
//! delete the module file and its line in [`apply`].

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
