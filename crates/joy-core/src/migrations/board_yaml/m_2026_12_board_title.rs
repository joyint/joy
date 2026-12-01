// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A saved board is named by its `title`.
//!
//! Up to 2026-12 a board file said `name`; since then it says `title`,
//! the word a milestone and an item use (JOY-02EB-5B). A board file from
//! before reads here as if it said `title`, and the file says so when the
//! board is next saved.
//!
//! This is the only place that knows the old word.

use serde_yaml_ng::Value;

pub fn migrate(mut value: Value) -> (Value, bool) {
    let moved = (|| {
        let map = value.as_mapping_mut()?;
        let name = map.remove("name")?;
        // a file that says both (two branches merged by plain git) keeps
        // what it says under the word of today
        if !map.contains_key("title") {
            map.insert("title".into(), name);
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
    fn a_board_from_before_reads_its_name_as_its_title() {
        let (value, moved) = migrate(read(
            "id: T-BD-01-AA\nname: Mine\ngroup: tag\nmembers: [m-one]\ncreated: 2026-11-30T10:00:00Z\n",
        ));
        assert!(moved);
        assert_eq!(value["title"], Value::from("Mine"));
        assert!(value.get("name").is_none());
        let board: crate::model::saved_board::SavedBoard =
            serde_yaml_ng::from_value(value).unwrap();
        assert_eq!(board.title, "Mine");
    }

    #[test]
    fn what_is_said_as_title_stays() {
        let (value, moved) = migrate(read("id: T-BD-01-AA\nname: Old\ntitle: New\n"));
        assert!(moved);
        assert_eq!(value["title"], Value::from("New"));
        assert!(value.get("name").is_none());
    }

    #[test]
    fn a_board_of_today_is_left_alone() {
        let text = "id: T-BD-01-AA\ntitle: Mine\ngroup: tag\n";
        let (value, moved) = migrate(read(text));
        assert!(!moved);
        assert_eq!(value, read(text));
    }
}
