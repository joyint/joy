// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The data a plugin shares with everybody in a project:
//! `.joy/plugins/<id>/data.yaml`. Every key carries the time it was written,
//! and where two states meet the later one of each key wins. A removed key
//! stays as an entry without a value, so that the removal wins too.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use super::Error;

/// For how long a removal is remembered.
const REMOVAL_KEPT: Duration = Duration::days(90);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<String>,
}

impl Entry {
    /// The same on every machine, also for two writes at the same moment.
    fn later(self, other: Entry) -> Entry {
        if (&other.at, &other.value) > (&self.at, &self.value) {
            other
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Data(BTreeMap<String, Entry>);

impl Data {
    pub fn parse(text: &str) -> Result<Data, Error> {
        if text.trim().is_empty() {
            return Ok(Data::default());
        }
        serde_yaml_ng::from_str(text)
            .map(Data)
            .map_err(|e| Error::Invalid(format!("the plugin's data cannot be read: {e}")))
    }

    pub fn to_text(&self) -> Result<String, Error> {
        serde_yaml_ng::to_string(&self.0)
            .map_err(|e| Error::Failed(format!("the plugin's data cannot be written: {e}")))
    }

    pub fn keys(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|(_, entry)| entry.value.is_some())
            .map(|(key, _)| key.clone())
            .collect()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.value.as_deref()
    }

    /// Answers whether anything changed. The new state is later than the one it
    /// replaces, whatever this machine's clock says.
    pub fn set(&mut self, key: &str, value: Option<&str>, now: DateTime<Utc>) -> bool {
        let old = self.0.get(key);
        if old.and_then(|entry| entry.value.as_deref()) == value {
            return false;
        }
        let at = match old {
            Some(entry) => now.max(entry.at + Duration::microseconds(1)),
            None => now,
        };
        let entry = Entry {
            at: whole_microseconds(at),
            value: value.map(str::to_string),
        };
        self.0.insert(key.to_string(), entry);
        self.0
            .retain(|_, entry| entry.value.is_some() || now - entry.at < REMOVAL_KEPT);
        true
    }

    /// Two states that came from `base`.
    fn merge(base: &Data, ours: Data, mut theirs: Data) -> Data {
        let mut merged = BTreeMap::new();
        for (key, our) in ours.0 {
            match theirs.0.remove(&key) {
                Some(their) => {
                    merged.insert(key, our.later(their));
                }
                // The other side has forgotten the removal both knew.
                None if base.0.get(&key) == Some(&our) => {}
                None => {
                    merged.insert(key, our);
                }
            }
        }
        merged.extend(
            theirs
                .0
                .into_iter()
                .filter(|(key, their)| base.0.get(key) != Some(their)),
        );
        Data(merged)
    }
}

fn whole_microseconds(at: DateTime<Utc>) -> DateTime<Utc> {
    at.to_rfc3339_opts(SecondsFormat::Micros, true)
        .parse()
        .unwrap_or(at)
}

/// Whether `path`, relative to the project, holds a plugin's shared data.
pub fn is_data_path(path: &str) -> bool {
    path.strip_prefix(".joy/plugins/")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(id, file)| super::files::valid_id(id) && file == super::files::DATA_FILE)
}

/// The Git merge of a data file. An unreadable `base` counts as none.
pub fn merge_texts(base: &str, ours: &str, theirs: &str) -> Result<String, Error> {
    let base = Data::parse(base).unwrap_or_default();
    Data::merge(&base, Data::parse(ours)?, Data::parse(theirs)?).to_text()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: u32) -> DateTime<Utc> {
        format!("2027-01-01T10:00:{second:02}Z").parse().unwrap()
    }

    fn data(entries: &[(&str, Option<&str>, u32)]) -> String {
        let mut data = Data::default();
        for (key, value, second) in entries {
            if value.is_none() {
                data.set(key, Some("before"), at(0));
            }
            data.set(key, *value, at(*second));
        }
        data.to_text().unwrap()
    }

    fn merged(base: &str, ours: &str, theirs: &str) -> Data {
        let one = merge_texts(base, ours, theirs).unwrap();
        let other = merge_texts(base, theirs, ours).unwrap();
        assert_eq!(one, other, "both sides come to the same state");
        Data::parse(&one).unwrap()
    }

    #[test]
    fn the_later_write_of_a_key_wins_and_other_keys_stay() {
        let ours = data(&[("a", Some("old"), 1), ("b", Some("ours"), 2)]);
        let theirs = data(&[("a", Some("new"), 3), ("c", Some("theirs"), 2)]);
        let merged = merged("", &ours, &theirs);
        assert_eq!(merged.get("a"), Some("new"));
        assert_eq!(merged.get("b"), Some("ours"));
        assert_eq!(merged.get("c"), Some("theirs"));
    }

    #[test]
    fn a_later_removal_wins_and_an_earlier_one_does_not() {
        let base = data(&[("a", Some("x"), 1), ("b", Some("x"), 1)]);
        let ours = data(&[("a", None, 5), ("b", None, 5)]);
        let theirs = data(&[("a", Some("y"), 3), ("b", Some("y"), 7)]);
        let merged = merged(&base, &ours, &theirs);
        assert_eq!(merged.get("a"), None);
        assert_eq!(merged.get("b"), Some("y"));
        assert_eq!(merged.keys(), vec!["b"]);
    }

    #[test]
    fn a_forgotten_removal_does_not_come_back() {
        let base = data(&[("a", None, 5)]);
        assert_eq!(merged(&base, &base, ""), Data::default());
    }

    #[test]
    fn a_write_is_later_than_what_it_replaces_even_with_a_slow_clock() {
        let mut ours = Data::default();
        ours.set("a", Some("first"), at(30));
        let theirs = ours.to_text().unwrap();
        ours.set("a", Some("second"), at(10));
        let merged = merged("", &ours.to_text().unwrap(), &theirs);
        assert_eq!(merged.get("a"), Some("second"));
    }

    #[test]
    fn an_old_removal_is_forgotten_with_the_next_write() {
        let mut data = Data::default();
        data.set("a", Some("x"), at(0));
        data.set("a", None, at(1));
        data.set("b", Some("x"), at(2) + Duration::days(91));
        assert!(!data.to_text().unwrap().contains("a:"));
    }

    #[test]
    fn only_a_plugins_data_file_is_merged_by_this_rule() {
        assert!(is_data_path(".joy/plugins/example/data.yaml"));
        assert!(!is_data_path(".joy/plugins/example/config.yaml"));
        assert!(!is_data_path(".joy/plugins/a/b/data.yaml"));
        assert!(!is_data_path(".joy/items/data.yaml"));
    }
}
