// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The four reports. A project, the time and the zone go in, nodes come out.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, NaiveDate};
use joy_model::nodes::{Node, Scalar};

use crate::project::{Item, Milestone, Project};
use crate::time::{Clock, Step, Unit, Window, DAY};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    NotFound(String),
    Invalid(String),
}

/// The statuses of remaining work in the order of the workflow.
const REMAINING: [&str; 5] = ["new", "open", "in-progress", "review", "deferred"];

/// What `group` counts by.
pub const FIELDS: [&str; 6] = ["status", "type", "priority", "assignee", "milestone", "tag"];

/// The windows `velocity` offers; it takes every other one as well.
const WINDOWS: [(&str, &str); 5] = [
    ("48h", "48 hours"),
    ("1w", "1 week"),
    ("2w", "2 weeks"),
    ("1m", "1 month"),
    ("3m", "3 months"),
];

/// A value and how a person reads it.
pub type Choice = (String, String);

pub fn fields() -> Vec<Choice> {
    FIELDS.map(|f| (f.to_string(), f.to_string())).into()
}

pub fn windows() -> Vec<Choice> {
    WINDOWS
        .map(|(value, label)| (value.to_string(), label.to_string()))
        .into()
}

pub fn milestones(all: &[Milestone]) -> Vec<Choice> {
    all.iter()
        .map(|m| (m.id.clone(), m.title.clone()))
        .collect()
}

pub fn milestone(project: &Project, clock: &Clock, id: &str) -> Result<Node, Problem> {
    Report::new(project, clock).milestone(id)
}

pub fn velocity(project: &Project, clock: &Clock, window: &str) -> Result<Node, Problem> {
    let window = Window::parse(clock, window).ok_or_else(|| {
        Problem::Invalid(format!(
            "\"{window}\" is no window. Write a number from 1 to 120 and h, d, w or m, for example 2w."
        ))
    })?;
    Ok(Report::new(project, clock).velocity(&window))
}

pub fn report(project: &Project, clock: &Clock) -> Node {
    Report::new(project, clock).project()
}

pub fn group(project: &Project, field: &str) -> Result<Node, Problem> {
    let remaining: Vec<&Item> = project.items.iter().filter(|i| is_remaining(i)).collect();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for item in &remaining {
        for name in names(project, item, field)? {
            *counts.entry(name).or_default() += 1;
        }
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let chart = if counts.is_empty() {
        names(project, &Item::default(), field)?;
        Node::text("No items remaining.")
    } else {
        Node::table(
            &format!("{} remaining", items(remaining.len())),
            &[field, "items"],
            counts
                .into_iter()
                .map(|(name, count)| vec![name.into(), count.into()])
                .collect(),
            "ranking",
        )
    };
    Ok(Node::group(
        &format!("Remaining items by {field}"),
        vec![chart],
    ))
}

/// The groups an item belongs to, as a person reads them.
fn names(project: &Project, item: &Item, field: &str) -> Result<Vec<String>, Problem> {
    let or = |names: Vec<String>, none: &str| {
        if names.is_empty() {
            vec![none.to_string()]
        } else {
            names
        }
    };
    Ok(match field {
        "status" => vec![item.status.clone()],
        "type" => vec![item.kind.clone()],
        "priority" => vec![item.priority.clone()],
        "assignee" => {
            let name = |id: &String| {
                let member = project.members.iter().find(|m| m.id == *id);
                member
                    .and_then(|m| m.name.clone().or_else(|| m.email.clone()))
                    .unwrap_or_else(|| id.clone())
            };
            or(item.assignees.iter().map(name).collect(), "Not assigned")
        }
        "milestone" => {
            let title = |id: &String| {
                let milestone = project.milestones.iter().find(|m| m.id == *id);
                milestone.map_or_else(|| id.clone(), |m| m.title.clone())
            };
            or(item.milestone.iter().map(title).collect(), "No milestone")
        }
        "tag" => or(item.tags.clone(), "No tag"),
        _ => {
            return Err(Problem::Invalid(format!(
                "Items cannot be grouped by \"{field}\". Use {}.",
                FIELDS.join(", ")
            )))
        }
    })
}

struct Report<'a> {
    project: &'a Project,
    clock: &'a Clock<'a>,
    /// The status changes of each item, oldest first.
    changes: HashMap<&'a str, Vec<(i64, &'a str)>>,
}

impl<'a> Report<'a> {
    fn new(project: &'a Project, clock: &'a Clock<'a>) -> Self {
        let mut changes: HashMap<&str, Vec<(i64, &str)>> = HashMap::new();
        for change in &project.changes {
            if let Some(at) = moment(&change.at) {
                changes
                    .entry(&change.item)
                    .or_default()
                    .push((at, &change.to));
            }
        }
        Report {
            project,
            clock,
            changes,
        }
    }

    fn milestone(&self, id: &str) -> Result<Node, Problem> {
        let milestone = self.project.milestones.iter().find(|m| m.id == id);
        let all: Vec<&Item> = self
            .project
            .items
            .iter()
            .filter(|i| i.milestone.as_deref() == Some(id))
            .collect();
        let title = match milestone {
            Some(m) => format!("Milestone {id} {}", m.title),
            None if !all.is_empty() => format!("Milestone {id}"),
            None => return Err(Problem::NotFound(format!("There is no milestone {id}."))),
        };
        let target = milestone.and_then(date).map(|d| self.clock.end_of(d));
        let target_day = target.map(|end| self.clock.day(end - 1));
        if all.is_empty() {
            let mut text = "No items in this milestone yet.".to_string();
            if let Some(day) = target_day {
                text += &format!(" Target date: {day}.");
            }
            return Ok(Node::group(&title, vec![Node::text(text)]));
        }

        let first = all
            .iter()
            .filter_map(|i| Some(self.changes_of(i).first()?.0))
            .min()
            .or_else(|| all.iter().filter_map(|i| moment(&i.created)).min())
            .unwrap_or(self.clock.now)
            .min(self.clock.now);
        let start = Step::Week.floor(self.clock, first);
        let until = self.last_moment(&all, target);

        let mut nodes = self.head(&all);
        nodes.extend(self.likely_done(&all, target_day.as_deref()));
        nodes.push(self.burndown(&all, start, until, target));
        nodes.extend(by_status(&all));
        nodes.push(by_type(&all));
        nodes.push(
            self.done_per_step(
                &all,
                start,
                until + 1,
                Step::of(self.clock.length(start, until)),
            )
            .unwrap_or_else(|| Node::text("Nothing is done yet.")),
        );
        Ok(Node::group(&title, arranged(nodes)))
    }

    fn velocity(&self, window: &Window) -> Node {
        let all: Vec<&Item> = self.project.items.iter().collect();
        let title = format!("Velocity, last {}", window.words);
        let done = self.done(&all, window.from, window.to);
        if done == 0 {
            return Node::group(&title, vec![self.nothing_done(&all, &window.words)]);
        }
        let before = self.done(&all, window.before, window.from);
        let step = Step::of(window.length);
        let mut nodes = vec![Node::value("Done", done)
            .with_hint(compared(done as f64 - before as f64, &window.words))];
        if step != Step::FourHours {
            let steps = window.length as f64 / step.length();
            nodes.push(
                Node::value(
                    &format!("Per {}", step.word()),
                    one_decimal(done as f64 / steps),
                )
                .with_hint(format!("Average over {}", window.span)),
            );
        }
        nodes.push(self.cycle_time(&all, window));
        nodes.extend(self.done_per_step(&all, window.from, window.to, step));
        Node::group(&title, arranged(nodes))
    }

    fn project(&self) -> Node {
        let title = "Project, last 8 weeks";
        let all: Vec<&Item> = self.project.items.iter().collect();
        if all.is_empty() {
            return Node::group(title, vec![Node::text("No items in this project yet.")]);
        }
        let mut from = Step::Week.floor(self.clock, self.clock.now);
        for _ in 0..7 {
            from = Step::Week.floor(self.clock, from - 1);
        }
        let mut nodes = self.head(&all);
        nodes.push(
            self.done_per_step(&all, from, self.clock.now + 1, Step::Week)
                .unwrap_or_else(|| self.nothing_done(&all, "8 weeks")),
        );
        nodes.extend(by_status(&all));
        nodes.extend(self.milestones());
        Node::group(title, arranged(nodes))
    }

    fn head(&self, all: &[&Item]) -> Vec<Node> {
        let remaining = count(all, is_remaining);
        let done = all.len() - remaining;
        let percent = (done as f64 / all.len() as f64 * 100.0).round();
        let window = Window::last(self.clock, 4, Unit::Week);
        let pace = |from, to| one_decimal(self.done(all, from, to) as f64 / 4.0);
        let now = pace(window.from, window.to);
        let before = pace(window.before, window.from);
        vec![
            Node::value("Remaining", remaining)
                .with_hint(format!("{done} of {} done, {percent} %", all.len())),
            Node::value("In review", count(all, |i| i.status == "review"))
                .with_hint("Waiting for approval"),
            self.cycle_time(all, &window),
            Node::value("Done per week", now).with_hint(compared(now - before, &window.words)),
        ]
    }

    /// From the first time in progress to done, compared with the window before
    /// where both have more than two items.
    fn cycle_time(&self, all: &[&Item], window: &Window) -> Node {
        let Some((days, items)) = self.cycle(all, window.from, window.to) else {
            return Node::value("Cycle time", "–").with_hint("Nothing started and done yet");
        };
        let hint = match self.cycle(all, window.before, window.from) {
            Some((before, earlier)) if items > 2 && earlier > 2 => {
                let change = one_decimal((days - before).abs());
                if change == 0.0 {
                    format!("Same as the {} before", window.words)
                } else {
                    format!(
                        "{change} {} {} than the {} before",
                        if change == 1.0 { "day" } else { "days" },
                        if days < before { "faster" } else { "slower" },
                        window.words
                    )
                }
            }
            _ => "From in progress to done".to_string(),
        };
        Node::value("Cycle time", days)
            .with_unit(if days == 1.0 { "day" } else { "days" })
            .with_hint(hint)
    }

    /// The average days from in progress to done, and of how many items.
    fn cycle(&self, all: &[&Item], from: i64, to: i64) -> Option<(f64, usize)> {
        let lengths: Vec<i64> = all
            .iter()
            .filter_map(|item| {
                let end = self.done_at(item).filter(|at| (from..to).contains(at))?;
                let started = |(_, status): &&(i64, &str)| *status == "in-progress";
                let (start, _) = self.changes_of(item).iter().find(started)?;
                Some(end - start)
            })
            .collect();
        let days = lengths.iter().sum::<i64>() as f64 / DAY as f64 / lengths.len() as f64;
        (!lengths.is_empty()).then(|| (one_decimal(days), lengths.len()))
    }

    fn likely_done(&self, all: &[&Item], target: Option<&str>) -> Option<Node> {
        let remaining = count(all, is_remaining);
        if remaining == 0 {
            return None;
        }
        let window = Window::last(self.clock, 4, Unit::Week);
        let done = self.done(all, window.from, window.to);
        let target = target
            .map(|day| format!(", target {day}"))
            .unwrap_or_default();
        Some(if done == 0 {
            Node::value("Likely done", "–")
                .with_hint(format!("Nothing done in the last 4 weeks{target}"))
        } else {
            let seconds = remaining as i64 * 28 * DAY / done as i64;
            Node::value("Likely done", self.clock.day(self.clock.now + seconds))
                .with_hint(format!("At the pace of the last 4 weeks{target}"))
        })
    }

    /// The remaining items over time. With a target date the ideal line runs
    /// from the items of the first step down to none.
    fn burndown(&self, all: &[&Item], start: i64, until: i64, target: Option<i64>) -> Node {
        let clock = self.clock;
        let end = target.map_or(until, |t| t.max(until));
        let step = Step::of(clock.length(start, end));
        let first_end = step.next(clock, start).min(until);
        let planned = count(all, |i| {
            moment(&i.created).is_none_or(|at| at <= first_end) && !self.is_done_at(i, start)
        });
        let ideal = |at: i64| {
            let target = target?;
            let left = if at == start {
                1.0
            } else if at >= target {
                0.0
            } else {
                1.0 - (at - start) as f64 / (target - start) as f64
            };
            Some(one_decimal(planned as f64 * left))
        };
        let remaining = |at: i64| {
            if at > until {
                None
            } else if at == until {
                Some(count(all, is_remaining))
            } else if at == start {
                Some(planned)
            } else {
                Some(count(all, |i| {
                    moment(&i.created).is_none_or(|created| created <= at)
                        && !self.is_done_at(i, at)
                }))
            }
        };
        let label = |at: i64| {
            let shown = if at == end && at > until { at - 1 } else { at };
            let format = if step.is_shorter_than_a_day() {
                "%Y-%m-%dT%H:%M"
            } else {
                "%Y-%m-%d"
            };
            clock.local(shown).format(format).to_string()
        };

        let mut points = vec![start, until];
        points.extend(step.split(clock, start, end).into_iter().map(|(_, to)| to));
        // One row for each label: that of `until`, otherwise the latest.
        points.sort_by_key(|at| (*at == until, *at));
        let points: BTreeMap<String, i64> = points.into_iter().map(|at| (label(at), at)).collect();

        let mut columns = vec!["date", "remaining"];
        if target.is_some() {
            columns.push("ideal");
        }
        let rows = points
            .into_iter()
            .map(|(label, at)| {
                let mut row = vec![Scalar::from(label), remaining(at).into()];
                if target.is_some() {
                    row.push(ideal(at).into());
                }
                row
            })
            .collect();
        let chart = Node::table("Burndown", &columns, rows, "line");
        match (target, ideal(until)) {
            (Some(target), Some(ideal)) => {
                let gap = (count(all, is_remaining) as f64 - ideal).round();
                let amount = items(gap.abs() as usize);
                let place = if gap > 0.0 {
                    format!("{amount} behind")
                } else if gap < 0.0 {
                    format!("{amount} ahead of")
                } else {
                    "On".to_string()
                };
                let day = clock.day(target - 1);
                chart.with_hint(format!("{place} the ideal line to {day}"))
            }
            _ => chart,
        }
    }

    /// Where the charts of a milestone end: now, or for a finished one the last
    /// completion or the target date, whichever is later.
    fn last_moment(&self, all: &[&Item], target: Option<i64>) -> i64 {
        let now = self.clock.now;
        if all.iter().any(|i| is_remaining(i)) {
            return now;
        }
        let last = all.iter().filter_map(|i| self.done_at(i)).max();
        last.max(target.map(|end| end - 1)).unwrap_or(now).min(now)
    }

    /// A chart of the items done in each step, a sentence when one step holds
    /// them all, nothing when none was done.
    fn done_per_step(&self, all: &[&Item], from: i64, to: i64, step: Step) -> Option<Node> {
        let steps: Vec<(i64, usize)> = step
            .split(self.clock, from, to)
            .into_iter()
            .map(|(start, end)| (start, self.done(all, start, end)))
            .collect();
        let mut filled = steps.iter().filter(|(_, done)| *done > 0);
        let (first, _) = *filled.next()?;
        if filled.next().is_none() {
            let when = step.phrase(self.clock, first);
            return Some(Node::text(format!("Everything was done {when}.")));
        }
        let column = match step {
            Step::Hour | Step::FourHours => "time".to_string(),
            Step::Month | Step::Year => step.word().to_string(),
            _ => format!("{} from", step.word()),
        };
        Some(Node::table(
            &format!("Done per {}", step.word()),
            &[&column, "done"],
            steps
                .into_iter()
                .map(|(start, done)| vec![step.label(self.clock, start).into(), done.into()])
                .collect(),
            "bar",
        ))
    }

    fn nothing_done(&self, all: &[&Item], words: &str) -> Node {
        let mut text = format!("Nothing was done in the last {words}.");
        if let Some(at) = all.iter().filter_map(|i| self.done_at(i)).max() {
            text += &format!(" The last item was done on {}.", self.clock.day(at));
        }
        Node::text(text)
    }

    /// The milestones with items by target date, those without a date last.
    fn milestones(&self) -> Option<Node> {
        let mut milestones: Vec<(&Milestone, Option<NaiveDate>)> = self
            .project
            .milestones
            .iter()
            .map(|m| (m, date(m)))
            .collect();
        milestones.sort_by_key(|(_, date)| (date.is_none(), *date));
        let rows: Vec<Vec<Scalar>> = milestones
            .into_iter()
            .filter_map(|(milestone, date)| {
                let belongs = |i: &Item| i.milestone.as_ref() == Some(&milestone.id);
                let all = self.project.items.iter().filter(|i| belongs(i));
                let (done, all) = all.fold((0usize, 0usize), |(done, all), item| {
                    (done + usize::from(!is_remaining(item)), all + 1)
                });
                let name = match date {
                    Some(date) => {
                        let day = self.clock.day(self.clock.end_of(date) - 1);
                        format!("{}, {day}", milestone.title)
                    }
                    None => milestone.title.clone(),
                };
                (all > 0).then(|| vec![name.into(), done.into(), all.into()])
            })
            .collect();
        (!rows.is_empty()).then(|| {
            Node::table("Milestones", &["milestone", "done", "all"], rows, "ranking")
                .with_hint("Done of all items")
        })
    }

    fn changes_of(&self, item: &Item) -> &[(i64, &'a str)] {
        self.changes
            .get(item.id.as_str())
            .map_or(&[], Vec::as_slice)
    }

    /// When a closed item was closed for the last time, if the log knows it.
    fn done_at(&self, item: &Item) -> Option<i64> {
        let (at, status) = self.changes_of(item).last()?;
        (!is_remaining(item) && *status == "closed").then_some(*at)
    }

    fn done(&self, all: &[&Item], from: i64, to: i64) -> usize {
        count(all, |i| {
            self.done_at(i).is_some_and(|at| (from..to).contains(&at))
        })
    }

    /// Whether an item was closed at a moment. One that is closed without a
    /// trace in the log counts as closed all along.
    fn is_done_at(&self, item: &Item, at: i64) -> bool {
        if !is_remaining(item) && self.done_at(item).is_none() {
            return true;
        }
        let before = |(changed, _): &&(i64, &str)| *changed <= at;
        let last = self.changes_of(item).iter().take_while(before).last();
        last.is_some_and(|(_, status)| *status == "closed")
    }
}

fn by_status(all: &[&Item]) -> Option<Node> {
    let rows: Vec<Vec<Scalar>> = REMAINING
        .iter()
        .map(|status| (*status, count(all, |i| i.status == *status)))
        .filter(|(_, items)| *items > 0)
        .map(|(status, items)| vec![status.into(), items.into()])
        .collect();
    (!rows.is_empty())
        .then(|| Node::table("Remaining by status", &["status", "items"], rows, "pie"))
}

fn by_type(all: &[&Item]) -> Node {
    let mut types: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let (mut effort_done, mut effort) = (0u32, 0u32);
    for item in all {
        let (done, items) = types.entry(&item.kind).or_default();
        let points = u32::from(item.effort.unwrap_or_default());
        *items += 1;
        effort += points;
        if !is_remaining(item) {
            *done += 1;
            effort_done += points;
        }
    }
    let mut types: Vec<_> = types.into_iter().collect();
    types.sort_by_key(|(_, (_, items))| std::cmp::Reverse(*items));
    let rows = types
        .into_iter()
        .map(|(kind, (done, items))| vec![kind.into(), done.into(), items.into()])
        .collect();
    let chart = Node::table("Done by type", &["type", "done", "all"], rows, "ranking");
    if effort == 0 {
        chart
    } else {
        chart.with_hint(format!("Effort: {effort_done} of {effort} points done"))
    }
}

/// Figures first, then sentences, then charts, each in their order.
fn arranged(mut nodes: Vec<Node>) -> Vec<Node> {
    nodes.sort_by_key(|node| match node {
        Node::Value { .. } => 0,
        Node::Text { .. } => 1,
        _ => 2,
    });
    nodes
}

fn is_remaining(item: &Item) -> bool {
    item.status != "closed"
}

fn count(all: &[&Item], which: impl Fn(&Item) -> bool) -> usize {
    all.iter().filter(|i| which(i)).count()
}

fn compared(change: f64, words: &str) -> String {
    let amount = one_decimal(change.abs());
    if amount == 0.0 {
        format!("Same as the {words} before")
    } else {
        let more = if change > 0.0 { "more" } else { "fewer" };
        format!("{amount} {more} than the {words} before")
    }
}

fn items(count: usize) -> String {
    format!("{count} item{}", if count == 1 { "" } else { "s" })
}

fn one_decimal(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn moment(text: &str) -> Option<i64> {
    Some(DateTime::parse_from_rfc3339(text).ok()?.timestamp())
}

fn date(milestone: &Milestone) -> Option<NaiveDate> {
    milestone.date.as_deref()?.parse().ok()
}

#[cfg(test)]
mod tests;
