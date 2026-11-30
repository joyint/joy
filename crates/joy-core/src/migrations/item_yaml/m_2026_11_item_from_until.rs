// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A job's times are the item's `from` and `until`.
//!
//! Up to 2026-11 only a job had a start and an end, inside its job part
//! as `window.not_before` and `window.until`. Since then every item has
//! `from` and `until` at its top level (JOY-02E9-C5) and the window is
//! gone. A job file from before reads here as if it said `from` and
//! `until`, and the file says so when the job is next saved. That save
//! also lifts the project's format to 6 (`store::FORMAT_ITEM_FROM_UNTIL`),
//! because a joy from before drops both.
//!
//! A file that says both a window and a top-level `from` or `until` (two
//! branches merged by plain git) keeps what it says at the top level.
//!
//! This is the only place that knows the window and `not_before`. The
//! older `deadline` is read as `until` by [`super::m_2026_10_job_until`],
//! which runs first.

use serde_yaml_ng::Value;

pub fn migrate(mut value: Value) -> (Value, bool) {
    let moved = (|| {
        let window = value
            .get_mut("job")?
            .as_mapping_mut()?
            .remove("window")?
            .as_mapping()?
            .clone();
        let top = value.as_mapping_mut()?;
        for (old, new) in [("not_before", "from"), ("until", "until")] {
            if let Some(v) = window.get(old) {
                if !top.contains_key(new) {
                    top.insert(new.into(), v.clone());
                }
            }
        }
        Some(())
    })();
    (value, moved.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Value {
        serde_yaml_ng::from_str(text).unwrap()
    }

    #[test]
    fn a_job_window_becomes_from_and_until() {
        let (value, moved) = migrate(read(
            "id: T-JOB-0001-AA\ntitle: x\njob:\n  scope: [T-0001-AA]\n  window:\n    not_before: 2026-08-01T00:00:00Z\n    until: 2026-09-01T18:00:00Z\n",
        ));
        assert!(moved);
        assert_eq!(value["from"], Value::from("2026-08-01T00:00:00Z"));
        assert_eq!(value["until"], Value::from("2026-09-01T18:00:00Z"));
        assert!(value["job"].get("window").is_none());
        assert!(value["job"].get("scope").is_some());
    }

    #[test]
    fn a_job_from_before_until_still_reads_through_both_migrations() {
        // `deadline` is the older word; the job_until migration reads it
        // first, this one then moves the window out.
        let (value, changed) = crate::migrations::item_yaml::apply(read(
            "id: T-JOB-0001-AA\ntitle: x\njob:\n  scope: []\n  window:\n    not_before: 2026-08-01T00:00:00Z\n    deadline: 2026-09-01T18:00:00Z\n",
        ));
        assert!(changed);
        assert_eq!(value["from"], Value::from("2026-08-01T00:00:00Z"));
        assert_eq!(value["until"], Value::from("2026-09-01T18:00:00Z"));
        assert!(value["job"].get("window").is_none());
        let item: crate::model::item::Item = serde_yaml_ng::from_value({
            let mut v = value;
            let m = v.as_mapping_mut().unwrap();
            for (k, val) in [
                ("type", "job"),
                ("status", "new"),
                ("priority", "medium"),
                ("created", "2026-08-01T00:00:00Z"),
                ("updated", "2026-08-01T00:00:00Z"),
            ] {
                m.insert(k.into(), val.into());
            }
            v
        })
        .unwrap();
        assert!(item.from.is_some() && item.until.is_some());
    }

    #[test]
    fn a_window_with_one_side_moves_that_side() {
        let (value, moved) = migrate(read(
            "id: T-JOB-0001-AA\njob:\n  scope: []\n  window:\n    not_before: 2026-08-01T00:00:00Z\n",
        ));
        assert!(moved);
        assert_eq!(value["from"], Value::from("2026-08-01T00:00:00Z"));
        assert!(value.get("until").is_none());
    }

    #[test]
    fn an_item_without_either_is_left_alone() {
        let text = "id: T-0001-AA\ntitle: x\njob:\n  scope: []\n";
        let (value, moved) = migrate(read(text));
        assert!(!moved);
        assert_eq!(value, read(text));
        let task = "id: T-0002-AA\ntitle: y\n";
        assert!(!migrate(read(task)).1);
    }

    #[test]
    fn what_is_said_at_the_top_stays() {
        let (value, moved) = migrate(read(
            "id: T-JOB-0001-AA\nuntil: 2026-12-24\njob:\n  scope: []\n  window:\n    until: 2026-09-01T18:00:00Z\n",
        ));
        assert!(moved);
        assert_eq!(value["until"], Value::from("2026-12-24"));
        assert!(value["job"].get("window").is_none());
    }
}
