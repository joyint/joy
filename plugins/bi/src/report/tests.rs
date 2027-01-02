// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use serde_json::{json, Value};

use super::*;
use crate::project::{Member, StatusChange};
use crate::time::tests::berlin;

fn clock(now: &str) -> Clock<'static> {
    Clock {
        now: moment(now).unwrap(),
        offset: &berlin,
    }
}

/// An example project with the reports in their accepted design.
struct Accepted {
    project: Project,
    clock: Clock<'static>,
    reports: Value,
}

fn accepted() -> Accepted {
    let mut data: Value =
        serde_json::from_str(include_str!("../../testdata/accepted.json")).unwrap();
    Accepted {
        clock: clock(data["now"].as_str().unwrap()),
        reports: data["reports"].take(),
        project: serde_json::from_value(data).unwrap(),
    }
}

/// Whole numbers compare equal however they are written.
fn plain(value: Value) -> Value {
    match value {
        Value::Number(n) => json!(n.as_f64()),
        Value::Array(all) => all.into_iter().map(plain).collect(),
        Value::Object(all) => all.into_iter().map(|(k, v)| (k, plain(v))).collect(),
        other => other,
    }
}

fn written(node: Node) -> Value {
    plain(serde_json::to_value(node).unwrap())
}

/// The children of a report by their label, a sentence by its text.
fn child(report: &Value, label: &str) -> Value {
    let children = report["children"].as_array().unwrap();
    let found = children.iter().find(|c| c["label"] == label);
    found.cloned().unwrap_or(Value::Null)
}

fn sentence(report: &Value) -> Option<&str> {
    let children = report["children"].as_array().unwrap();
    children.iter().find_map(|c| c["text"].as_str())
}

type Row<'a> = (&'a str, &'a str, &'a str, &'a [(&'a str, &'a str)]);

/// A project of items written as `(id, status, created, changes)`, all in the
/// milestone `MS-01`.
fn project(items: &[Row]) -> Project {
    let mut project = Project {
        milestones: vec![Milestone {
            id: "MS-01".into(),
            title: "First".into(),
            date: Some("2026-11-30".into()),
        }],
        ..Project::default()
    };
    for (id, status, created, changes) in items {
        project.items.push(Item {
            id: id.to_string(),
            kind: "task".into(),
            status: status.to_string(),
            priority: "medium".into(),
            milestone: Some("MS-01".into()),
            created: created.to_string(),
            ..Item::default()
        });
        project
            .changes
            .extend(changes.iter().map(|(at, to)| StatusChange {
                item: id.to_string(),
                at: at.to_string(),
                to: to.to_string(),
            }));
    }
    project
}

const DONE_THIS_WEEK: [(&str, &str); 2] = [
    ("2026-11-16T09:00:00Z", "in-progress"),
    ("2026-11-17T21:00:00Z", "closed"),
];

#[test]
fn the_milestone_report_is_the_accepted_one_with_its_likely_end() {
    let Accepted {
        project,
        clock,
        mut reports,
    } = accepted();
    let expected = reports["milestone"]["children"].as_array_mut().unwrap();
    expected.insert(
        4,
        json!({"kind": "value", "label": "Likely done", "value": "10 Dec",
               "hint": "At the pace of the last 4 weeks, target 11 Dec"}),
    );
    let report = written(milestone(&project, &clock, "MS-03").unwrap());
    assert_eq!(report, plain(reports["milestone"].take()));
}

#[test]
fn the_velocity_reports_are_the_accepted_ones() {
    let accepted = accepted();
    for (window, name) in [("30d", "velocity_30d"), ("2w", "velocity_2w")] {
        let report = velocity(&accepted.project, &accepted.clock, window).unwrap();
        assert_eq!(written(report), plain(accepted.reports[name].clone()));
    }
}

#[test]
fn the_project_report_is_the_accepted_one() {
    let accepted = accepted();
    assert_eq!(
        written(report(&accepted.project, &accepted.clock)),
        plain(accepted.reports["report"].clone())
    );
}

#[test]
fn the_group_report_is_the_accepted_one() {
    let accepted = accepted();
    assert_eq!(
        written(group(&accepted.project, "milestone").unwrap()),
        plain(accepted.reports["group"].clone())
    );
}

#[test]
fn one_step_becomes_a_sentence() {
    let project = project(&[
        ("A-1", "closed", "2026-11-01T09:00:00Z", &DONE_THIS_WEEK),
        ("A-2", "new", "2026-11-01T09:00:00Z", &[]),
    ]);
    let clock = clock("2026-11-19T08:41:00Z");
    let report = written(velocity(&project, &clock, "30d").unwrap());
    assert_eq!(
        sentence(&report),
        Some("Everything was done in the week of 16 Nov.")
    );
    assert_eq!(child(&report, "Done per week"), Value::Null);
    assert_eq!(child(&report, "Cycle time")["value"], json!(1.5));
    assert_eq!(
        child(&report, "Cycle time")["hint"],
        "From in progress to done"
    );
}

#[test]
fn without_data_a_sentence_names_the_last_completion() {
    let project = project(&[("A-1", "closed", "2026-11-01T09:00:00Z", &DONE_THIS_WEEK)]);
    let late = clock("2027-02-19T08:41:00Z");
    let report = written(velocity(&project, &late, "30d").unwrap());
    assert_eq!(
        report["children"],
        json!([{"kind": "text",
                "text": "Nothing was done in the last 30 days. The last item was done on 17 Nov."}])
    );
    let report = written(super::report(&project, &late));
    assert_eq!(
        sentence(&report),
        Some("Nothing was done in the last 8 weeks. The last item was done on 17 Nov.")
    );
}

#[test]
fn a_project_that_never_finished_anything_names_no_completion() {
    let project = project(&[("A-1", "new", "2026-11-01T09:00:00Z", &[])]);
    let report = velocity(&project, &clock("2026-11-19T08:41:00Z"), "1d").unwrap();
    assert_eq!(
        written(report),
        json!({"kind": "group", "label": "Velocity, last day",
               "children": [{"kind": "text", "text": "Nothing was done in the last day."}]})
    );
}

#[test]
fn a_four_hour_step_shows_no_average() {
    let project = project(&[("A-1", "closed", "2026-11-01T09:00:00Z", &DONE_THIS_WEEK)]);
    let report = written(velocity(&project, &clock("2026-11-18T08:41:00Z"), "2d").unwrap());
    let labels: Vec<_> = report["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["label"].as_str().unwrap_or("sentence"))
        .collect();
    assert_eq!(labels, ["Done", "Cycle time", "sentence"]);
    assert_eq!(
        sentence(&report),
        Some("Everything was done in the 4 hours from 20:00 on 17 Nov.")
    );
}

#[test]
fn reopened_items_are_remaining_and_count_only_their_last_completion() {
    let project = project(&[
        (
            "A-1",
            "open",
            "2026-11-01T09:00:00Z",
            &[
                ("2026-11-10T09:00:00Z", "closed"),
                ("2026-11-11T09:00:00Z", "open"),
            ],
        ),
        (
            "A-2",
            "closed",
            "2026-11-01T09:00:00Z",
            &[
                ("2026-11-03T09:00:00Z", "closed"),
                ("2026-11-04T09:00:00Z", "open"),
                ("2026-11-18T09:00:00Z", "closed"),
            ],
        ),
    ]);
    let report = written(velocity(&project, &clock("2026-11-19T08:41:00Z"), "3w").unwrap());
    assert_eq!(child(&report, "Done")["value"], json!(1.0));
    assert_eq!(child(&report, "Cycle time")["value"], json!(0.0));
}

#[test]
fn deferred_items_remain() {
    let project = project(&[
        ("A-1", "deferred", "2026-11-01T09:00:00Z", &[]),
        ("A-2", "closed", "2026-11-01T09:00:00Z", &DONE_THIS_WEEK),
    ]);
    let clock = clock("2026-11-19T08:41:00Z");
    let report = written(milestone(&project, &clock, "MS-01").unwrap());
    assert_eq!(child(&report, "Remaining")["value"], json!(1.0));
    assert_eq!(
        child(&report, "Remaining by status")["rows"],
        json!([["deferred", 1.0]])
    );
}

#[test]
fn the_burndown_starts_with_the_items_of_its_first_step() {
    let created = "2026-11-10T09:00:00Z";
    let project = project(&[
        (
            "A-1",
            "in-progress",
            created,
            &[("2026-11-10T10:00:00Z", "in-progress")],
        ),
        ("A-2", "new", created, &[]),
    ]);
    let clock = clock("2026-11-19T08:41:00Z");
    let report = written(milestone(&project, &clock, "MS-01").unwrap());
    let burndown = child(&report, "Burndown");
    assert_eq!(
        burndown["rows"],
        json!([
            ["2026-11-09", 2.0, 2.0],
            ["2026-11-16", 2.0, 1.4],
            ["2026-11-19", 2.0, 1.1],
            ["2026-11-23", null, 0.7],
            ["2026-11-30", null, 0.0],
        ])
    );
    assert_eq!(burndown["hint"], "1 item behind the ideal line to 30 Nov");
    assert_eq!(child(&report, "Likely done")["value"], "–");
    assert_eq!(sentence(&report), Some("Nothing is done yet."));
}

#[test]
fn a_milestone_without_a_date_has_no_ideal_line_and_no_target() {
    let mut project = project(&[
        ("A-1", "new", "2026-11-01T09:00:00Z", &[]),
        ("A-2", "closed", "2026-11-01T09:00:00Z", &DONE_THIS_WEEK),
    ]);
    project.milestones[0].date = None;
    let clock = clock("2026-11-19T08:41:00Z");
    let report = written(milestone(&project, &clock, "MS-01").unwrap());
    let burndown = child(&report, "Burndown");
    assert_eq!(burndown["columns"], json!(["date", "remaining"]));
    assert_eq!(burndown["hint"], Value::Null);
    assert_eq!(
        child(&report, "Likely done")["hint"],
        "At the pace of the last 4 weeks"
    );
}

#[test]
fn an_overdue_milestone_is_measured_against_none_left() {
    let project = project(&[("A-1", "new", "2026-11-10T09:00:00Z", &[])]);
    let clock = clock("2026-12-10T08:41:00Z");
    let report = written(milestone(&project, &clock, "MS-01").unwrap());
    let burndown = child(&report, "Burndown");
    assert_eq!(burndown["hint"], "1 item behind the ideal line to 30 Nov");
    let rows = burndown["rows"].as_array().unwrap();
    assert_eq!(rows.last().unwrap(), &json!(["2026-12-10", 1.0, 0.0]));
}

#[test]
fn a_finished_milestone_ends_with_its_target_and_has_no_likely_end() {
    let project = project(&[("A-1", "closed", "2026-11-01T09:00:00Z", &DONE_THIS_WEEK)]);
    let clock = clock("2027-06-01T08:41:00Z");
    let report = written(milestone(&project, &clock, "MS-01").unwrap());
    let rows = child(&report, "Burndown")["rows"].clone();
    assert_eq!(
        rows,
        json!([
            ["2026-11-16", 1.0, 1.0],
            ["2026-11-23", 0.0, 0.5],
            ["2026-11-30", 0.0, 0.0]
        ])
    );
    assert_eq!(child(&report, "Likely done"), Value::Null);
    assert_eq!(child(&report, "Remaining by status"), Value::Null);
}

#[test]
fn an_item_closed_without_a_trace_is_done_but_in_no_step() {
    let project = project(&[
        ("A-1", "closed", "2026-11-01T09:00:00Z", &[]),
        ("A-2", "closed", "2026-11-01T09:00:00Z", &DONE_THIS_WEEK),
        ("A-3", "new", "2026-11-01T09:00:00Z", &[]),
    ]);
    let clock = clock("2026-11-19T08:41:00Z");
    let report = written(milestone(&project, &clock, "MS-01").unwrap());
    assert_eq!(child(&report, "Remaining")["hint"], "2 of 3 done, 67 %");
    assert_eq!(child(&report, "Burndown")["rows"][0][1], json!(2.0));
}

#[test]
fn an_empty_milestone_says_so() {
    let project = project(&[]);
    let clock = clock("2026-11-19T08:41:00Z");
    assert_eq!(
        written(milestone(&project, &clock, "MS-01").unwrap())["children"],
        json!([{"kind": "text",
                "text": "No items in this milestone yet. Target date: 30 Nov."}])
    );
}

#[test]
fn an_empty_project_says_so() {
    let clock = clock("2026-11-19T08:41:00Z");
    assert_eq!(
        written(report(&Project::default(), &clock))["children"],
        json!([{"kind": "text", "text": "No items in this project yet."}])
    );
    assert_eq!(
        written(group(&Project::default(), "status").unwrap())["children"],
        json!([{"kind": "text", "text": "No items remaining."}])
    );
}

#[test]
fn what_cannot_be_reported_is_refused() {
    let project = project(&[]);
    let clock = clock("2026-11-19T08:41:00Z");
    assert!(matches!(
        milestone(&project, &clock, "MS-99"),
        Err(Problem::NotFound(text)) if text == "There is no milestone MS-99."
    ));
    assert!(matches!(
        velocity(&project, &clock, "2y"),
        Err(Problem::Invalid(_))
    ));
    assert!(matches!(
        group(&project, "colour"),
        Err(Problem::Invalid(_))
    ));
}

#[test]
fn groups_read_as_a_person_knows_them() {
    let mut project = project(&[
        ("A-1", "new", "2026-11-01T09:00:00Z", &[]),
        ("A-2", "open", "2026-11-01T09:00:00Z", &[]),
        ("A-3", "closed", "2026-11-01T09:00:00Z", &[]),
    ]);
    project.members = vec![Member {
        id: "m-1".into(),
        name: Some("Anna".into()),
        email: None,
    }];
    project.items[0].assignees = vec!["m-1".into(), "m-2".into()];
    project.items[2].assignees = vec!["m-1".into()];
    project.items[1].tags = vec!["api".into()];
    let rows = |field| written(group(&project, field).unwrap())["children"][0]["rows"].clone();
    assert_eq!(
        rows("assignee"),
        json!([["Anna", 1.0], ["Not assigned", 1.0], ["m-2", 1.0]])
    );
    assert_eq!(rows("tag"), json!([["No tag", 1.0], ["api", 1.0]]));
    assert_eq!(rows("milestone"), json!([["First", 2.0]]));
    assert_eq!(rows("type"), json!([["task", 2.0]]));
}

#[test]
fn every_offered_value_gives_a_report() {
    let project = project(&[("A-1", "new", "2026-11-01T09:00:00Z", &[])]);
    let clock = clock("2026-11-19T08:41:00+01:00");
    let offered = milestones(&project.milestones);
    assert_eq!(offered, [("MS-01".to_string(), "First".to_string())]);
    for (id, _) in offered {
        milestone(&project, &clock, &id).unwrap();
    }
    for value in WINDOWS {
        let label = joy_plugin_sdk::texts!().choice("window", value);
        assert_eq!(Window::parse(&clock, value).unwrap().span, label);
        velocity(&project, &clock, value).unwrap();
    }
    for field in FIELDS {
        group(&project, field).unwrap();
    }
}

#[test]
fn a_window_nobody_offers_works_all_the_same() {
    let project = project(&[]);
    let clock = clock("2026-11-19T08:41:00+01:00");
    velocity(&project, &clock, "30d").unwrap();
}
