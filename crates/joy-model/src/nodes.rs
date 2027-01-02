// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a plugin command answers: one tree of data nodes as JSON. The app
//! mirrors these types in `@joyint/plugin-schema`; the `kind` tags and field
//! names are the same there.

use serde::{Deserialize, Serialize};

/// One cell or figure. An empty cell is [`Scalar::Null`], never 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scalar {
    Text(String),
    Number(f64),
    Bool(bool),
    Null,
}

impl From<&str> for Scalar {
    fn from(v: &str) -> Self {
        Scalar::Text(v.to_string())
    }
}

impl From<String> for Scalar {
    fn from(v: String) -> Self {
        Scalar::Text(v)
    }
}

impl From<usize> for Scalar {
    fn from(v: usize) -> Self {
        Scalar::Number(v as f64)
    }
}

impl From<f64> for Scalar {
    fn from(v: f64) -> Self {
        Scalar::Number(v)
    }
}

impl<T: Into<Scalar>> From<Option<T>> for Scalar {
    fn from(v: Option<T>) -> Self {
        v.map_or(Scalar::Null, Into::into)
    }
}

/// The most characters a node to copy holds.
pub const COPY_LIMIT: usize = 2000;

/// `hint` is one small line of words below the label or the figure. `view` is
/// one of `plain`, `badge`, `sparkline`, `bar`, `line`, `pie`, `ranking`; the
/// app refuses any other.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Node {
    Value {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        value: Scalar,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<String>,
    },
    /// The first column names the row, the others are its figures.
    Table {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        columns: Vec<String>,
        rows: Vec<Vec<Scalar>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<String>,
    },
    List {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        items: Vec<Scalar>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<String>,
    },
    Text {
        text: String,
    },
    /// Plain text of several lines to copy, with no markup; the app offers a
    /// copy button, the CLI prints it as it is.
    Copy {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        text: String,
    },
    Group {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        children: Vec<Node>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<String>,
    },
}

impl Node {
    pub fn value(label: &str, value: impl Into<Scalar>) -> Self {
        Node::Value {
            label: Some(label.to_string()),
            value: value.into(),
            unit: None,
            hint: None,
            view: None,
        }
    }

    pub fn table(label: &str, columns: &[&str], rows: Vec<Vec<Scalar>>, view: &str) -> Self {
        Node::Table {
            label: Some(label.to_string()),
            hint: None,
            columns: columns.iter().map(|c| c.to_string()).collect(),
            rows,
            view: Some(view.to_string()),
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Node::Text { text: text.into() }
    }

    /// Text to copy, at most [`COPY_LIMIT`] characters; the rest is cut off.
    pub fn copy(text: &str) -> Self {
        Node::Copy {
            label: None,
            text: text.chars().take(COPY_LIMIT).collect(),
        }
    }

    /// The label of a node to copy.
    pub fn with_label(mut self, text: &str) -> Self {
        if let Node::Copy { label, .. } = &mut self {
            *label = Some(text.to_string());
        }
        self
    }

    pub fn group(label: &str, children: Vec<Node>) -> Self {
        Node::Group {
            label: Some(label.to_string()),
            children,
            view: None,
        }
    }

    /// Sets the unit of a value; the other kinds have none.
    pub fn with_unit(mut self, text: &str) -> Self {
        if let Node::Value { unit, .. } = &mut self {
            *unit = Some(text.to_string());
        }
        self
    }

    /// Sets the hint of a value or a table; the other kinds have none.
    pub fn with_hint(mut self, text: impl Into<String>) -> Self {
        if let Node::Value { hint, .. } | Node::Table { hint, .. } = &mut self {
            *hint = Some(text.into());
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn absent_options_are_left_out_and_empty_cells_are_null() {
        let node = Node::group(
            "Report",
            vec![
                Node::value("Done", 3usize),
                Node::value("Cycle time", 1.5)
                    .with_unit("days")
                    .with_hint("Faster"),
                Node::table(
                    "Burndown",
                    &["date", "remaining"],
                    vec![vec!["Mon".into(), Scalar::from(None::<usize>)]],
                    "line",
                ),
                Node::text("Nothing else."),
            ],
        );
        assert_eq!(
            serde_json::to_value(&node).unwrap(),
            json!({"kind": "group", "label": "Report", "children": [
                {"kind": "value", "label": "Done", "value": 3.0},
                {"kind": "value", "label": "Cycle time", "value": 1.5, "unit": "days", "hint": "Faster"},
                {"kind": "table", "label": "Burndown", "columns": ["date", "remaining"],
                 "rows": [["Mon", null]], "view": "line"},
                {"kind": "text", "text": "Nothing else."},
            ]})
        );
    }

    #[test]
    fn a_tree_reads_back_as_it_was_written() {
        let node = Node::group(
            "Report",
            vec![Node::table(
                "Items",
                &["status", "items"],
                vec![vec!["open".into(), 2usize.into()]],
                "ranking",
            )
            .with_hint("All of them")],
        );
        let text = serde_json::to_string(&node).unwrap();
        assert_eq!(serde_json::from_str::<Node>(&text).unwrap(), node);
    }

    #[test]
    fn whole_numbers_without_a_fraction_are_read() {
        let node: Node = serde_json::from_str(r#"{"kind":"value","value":3}"#).unwrap();
        assert!(matches!(node, Node::Value { value: Scalar::Number(n), .. } if n == 3.0));
    }
}

#[cfg(test)]
mod copy_tests {
    use super::*;

    #[test]
    fn a_text_to_copy_holds_at_most_its_limit_and_keeps_its_lines() {
        let node = Node::copy("one\ntwo").with_label("Return address");
        let json = serde_json::to_value(&node).unwrap();
        assert_eq!(json["kind"], "copy");
        assert_eq!(json["label"], "Return address");
        assert_eq!(json["text"], "one\ntwo");
        let Node::Copy { text, .. } = Node::copy(&"x".repeat(COPY_LIMIT + 10)) else {
            panic!("a copy node");
        };
        assert_eq!(text.chars().count(), COPY_LIMIT);
    }
}
