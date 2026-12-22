// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A job's execution records are its `activity`.
//!
//! A job file written before JOY-027B-09 keeps them under `attempts`:
//! here they read as `activity`, and the file says `activity` when the job
//! is next saved.

use serde_yaml_ng::Value;

pub fn migrate(mut value: Value) -> (Value, bool) {
    let moved = (|| {
        let job = value.get_mut("job")?.as_mapping_mut()?;
        let records = job.remove("attempts")?;
        // a file that says both keeps what it says under the word of today
        if !job.contains_key("activity") {
            job.insert("activity".into(), records);
        }
        Some(())
    })();
    (value, moved.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_from_before_keeps_its_records_as_activity() {
        let text = "id: T-JOB-0001-AA\ntitle: x\njob:\n  scope: [T-0001-AA]\n  attempts:\n  - at: 2026-08-01T00:00:00Z\n";
        let (out, changed) = migrate(serde_yaml_ng::from_str(text).unwrap());
        assert!(changed);
        assert!(out["job"].get("attempts").is_none());
        assert_eq!(
            out["job"]["activity"][0]["at"],
            Value::from("2026-08-01T00:00:00Z")
        );
        assert!(!migrate(out).1);
        for text in [
            "id: T-0001-AA\ntitle: x\n",
            "id: T-JOB-0001-AA\ntitle: x\njob:\n  scope: []\n",
        ] {
            assert!(!migrate(serde_yaml_ng::from_str(text).unwrap()).1, "{text}");
        }
    }

    #[test]
    fn a_file_that_says_both_keeps_activity() {
        let text =
            "id: T-JOB-0001-AA\ntitle: x\njob:\n  scope: []\n  attempts: [a]\n  activity: [b]\n";
        let (out, changed) = migrate(serde_yaml_ng::from_str(text).unwrap());
        assert!(changed);
        assert_eq!(out["job"]["activity"][0], Value::from("b"));
        assert!(out["job"].get("attempts").is_none());
    }
}
