// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The activity block: the persisted record of what a turn DID (thoughts, tool
//! calls, answered permission round-trips) as the versioned JSON
//! (`parseDetails`, v1) the app's thread renders. One producer builds it;
//! TypeScript only parses it and shows it live.

/// One tool call as the block shows it: what it was, how it ended, and when the
/// call had to pass the gate, how that was answered.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ToolStep {
    pub title: String,
    pub status: String,
    /// "allowed", "allowed (joy)", "denied", or the present person's answer
    /// "allowed (person)", "denied (person)", "denied (no answer)"; absent when
    /// the call needed no permission at all.
    pub answered: Option<String>,
}

impl ToolStep {
    pub fn new(title: impl Into<String>, status: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            status: status.into(),
            answered: None,
        }
    }
}

/// One non-text content block the agent sent: the FACT and its shape, never the
/// payload. `label` is built where the block is recognized, so live view and
/// record say the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentInfo {
    /// "image" | "audio" | "resource" | "link" | "content" (unknown kind)
    pub kind: String,
    /// Human line: name and/or MIME and size, e.g. "image/png · 213 kB".
    pub label: String,
}

#[derive(Debug, Default, Clone)]
pub struct Activity {
    pub thoughts: String,
    /// One entry per tool CALL, gate answer included.
    pub tools: Vec<ToolStep>,
    /// Answered permission round-trips that could NOT be matched to a call
    /// (an agent that asks without announcing the call first). Normally
    /// empty; kept so such an answer is still visible instead of dropped.
    pub permissions: Vec<(String, String)>,
    /// Non-text content blocks the agent sent: visible as facts, the payloads
    /// are not carried.
    pub contents: Vec<ContentInfo>,
    /// How the turn ended when it did not end by itself: "idle-timeout" (the
    /// host cancelled a silent turn), "capped" (the spend cap), "auth-required"
    /// (the agent refused the turn until its login). Absent for a turn the
    /// agent finished.
    pub ended: Option<String>,
    /// The plan the turn produced, as Markdown, in ONE shape whatever the tool
    /// did with it (`crate::adapter_behaviour`). The thread shows it as the
    /// answer.
    pub plan: Option<String>,
}

impl Activity {
    /// The persisted v1 details JSON, or None when the turn had no
    /// activity worth a block (a plain text answer).
    pub fn to_details_json(&self) -> Option<String> {
        if self.thoughts.is_empty()
            && self.tools.is_empty()
            && self.permissions.is_empty()
            && self.contents.is_empty()
            && self.ended.is_none()
            && self.plan.is_none()
        {
            return None;
        }
        let tools: Vec<serde_json::Value> = self
            .tools
            .iter()
            .map(|step| match &step.answered {
                Some(answer) => serde_json::json!({
                    "title": step.title,
                    "status": step.status.to_lowercase(),
                    "answered": answer,
                }),
                None => serde_json::json!({
                    "title": step.title,
                    "status": step.status.to_lowercase(),
                }),
            })
            .collect();
        let permissions: Vec<serde_json::Value> = self
            .permissions
            .iter()
            .map(|(title, answered)| serde_json::json!({ "title": title, "answered": answered }))
            .collect();
        let contents: Vec<serde_json::Value> = self
            .contents
            .iter()
            .map(|c| serde_json::json!({ "kind": c.kind, "label": c.label }))
            .collect();
        let mut block = serde_json::json!({
            "v": 1,
            "thoughts": self.thoughts,
            "tools": tools,
            "permissions": permissions,
        });
        // only when present: v1 parsers that predate the field read the
        // block unchanged
        if !contents.is_empty() {
            block["contents"] = serde_json::Value::Array(contents);
        }
        if let Some(ended) = &self.ended {
            block["ended"] = serde_json::Value::String(ended.clone());
        }
        if let Some(plan) = &self.plan {
            block["plan"] = serde_json::Value::String(plan.clone());
        }
        Some(block.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_without_activity_has_no_block() {
        assert_eq!(Activity::default().to_details_json(), None);
    }

    #[test]
    fn the_block_matches_the_apps_parse_shape() {
        // The v1 contract the thread's parseDetails reads: v, thoughts,
        // tools[{title,status}], permissions[{title,answered}]; statuses
        // normalized to lowercase.
        let activity = Activity {
            thoughts: "brief reasoning".into(),
            tools: vec![ToolStep {
                title: "Read a".into(),
                status: "COMPLETED".into(),
                answered: Some("allowed".into()),
            }],
            permissions: vec![("Edit b".into(), "allowed".into())],
            ended: None,
            contents: vec![ContentInfo {
                kind: "image".into(),
                label: "image/png · 6 B".into(),
            }],
            plan: Some("## Plan\n\n1. read\n2. write".into()),
        };
        let v: serde_json::Value =
            serde_json::from_str(&activity.to_details_json().expect("a block")).expect("json");
        assert_eq!(v["v"], 1);
        // the plan rides the record in one shape, whatever tool made it
        assert_eq!(v["plan"], "## Plan\n\n1. read\n2. write");
        assert_eq!(v["thoughts"], "brief reasoning");
        assert_eq!(v["tools"][0]["title"], "Read a");
        assert_eq!(v["tools"][0]["status"], "completed");
        // the gate answer rides WITH its call, not as a step of its own
        assert_eq!(v["tools"][0]["answered"], "allowed");
        // content rows: kind + the one label
        assert_eq!(v["contents"][0]["kind"], "image");
        assert_eq!(v["contents"][0]["label"], "image/png · 6 B");
        assert_eq!(v["permissions"][0]["title"], "Edit b");
        assert_eq!(v["permissions"][0]["answered"], "allowed");
    }
}
