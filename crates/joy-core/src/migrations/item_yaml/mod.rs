// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Schema migrations for item YAML, like [`super::project_yaml`]: pure on-read
//! transforms between YAML parse and the typed model. The migrated form
//! persists when the item is next SAVED (`items::save_item`), never as a mass
//! rewrite. Removing a migration is deleting its module file and its line in
//! [`apply`].

mod m_2026_07_drop_stored_history;
mod m_2026_10_job_until;
mod m_2026_11_item_from_until;
mod m_2026_12_job_activity;

use serde_yaml_ng::Value;

/// Apply every item migration in order. Returns the (possibly migrated)
/// value and whether anything changed.
pub fn apply(value: Value) -> (Value, bool) {
    let mut changed = false;
    let (value, c) = m_2026_07_drop_stored_history::migrate(value);
    changed |= c;
    let (value, c) = m_2026_10_job_until::migrate(value);
    changed |= c;
    let (value, c) = m_2026_11_item_from_until::migrate(value);
    changed |= c;
    let (value, c) = m_2026_12_job_activity::migrate(value);
    changed |= c;
    (value, changed)
}
