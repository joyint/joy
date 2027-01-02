// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Joins the reports to joy: reads the project through its interface and
//! answers the commands.

use std::time::{SystemTime, UNIX_EPOCH};

use joy_plugin_sdk::nodes::to_json;
use joy_plugin_sdk::plugin::*;
use joy_plugin_sdk::{context, project as joy, Error};

use crate::project::{Item, Member, Milestone, Project, StatusChange};
use crate::report::{self, Problem};
use crate::time::Clock;

const SINCE_THE_BEGINNING: &str = "1970-01-01T00:00:00Z";

struct Bi;

impl Plugin for Bi {
    fn describe() -> Manifest {
        Manifest {
            id: "bi".into(),
            display: "Joy BI".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            summary: "Reports on milestones, pace and remaining work.".into(),
            rights: Rights {
                items: ItemRights::READ,
                ..no_rights()
            },
        }
    }

    fn commands() -> Vec<Command> {
        let command = |name: &str, summary: &str, args| Command {
            name: name.into(),
            summary: summary.into(),
            args,
        };
        vec![
            command(
                "milestone",
                "Progress, burndown and likely end of a milestone",
                vec![argument("id", "Milestone", "choice")],
            ),
            command(
                "velocity",
                "Items done in a window such as 48h, 30d, 2w or 3m",
                vec![argument("window", "Window", "choice")],
            ),
            command("report", "The project over the last 8 weeks", vec![]),
            command(
                "group",
                "Remaining items by a field",
                vec![argument("field", "Field", "choice")],
            ),
        ]
    }

    fn settings() -> Vec<Field> {
        vec![]
    }

    fn choices(key: String, _: Option<String>) -> Result<Vec<(String, String)>, Error> {
        Ok(match key.as_str() {
            "field" => report::fields(),
            "id" => report::milestones(&milestones()?),
            "window" => report::windows(),
            _ => vec![],
        })
    }

    fn check(_: String, _: String) -> Result<(), Error> {
        Ok(())
    }

    fn run(command: String, args: Vec<(String, String)>) -> Result<String, Error> {
        let argument = |name: &str| {
            let given = args.iter().find(|(key, _)| key == name);
            given
                .map(|(_, value)| value.as_str())
                .ok_or_else(|| Error::Invalid(format!("The argument {name} is missing.")))
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let clock = Clock {
            now: now.map_or(0, |since| since.as_secs() as i64),
            offset: &context::utc_offset,
        };
        let node = match command.as_str() {
            "milestone" => report::milestone(&with_changes()?, &clock, argument("id")?),
            "velocity" => report::velocity(&with_changes()?, &clock, argument("window")?),
            "report" => Ok(report::report(&with_changes()?, &clock)),
            "group" => report::group(&with_members()?, argument("field")?),
            other => Err(Problem::NotFound(format!("There is no command {other}."))),
        };
        node.map(|node| to_json(&node))
            .map_err(|problem| match problem {
                Problem::NotFound(text) => Error::NotFound(text),
                Problem::Invalid(text) => Error::Invalid(text),
            })
    }
}

fn argument(key: &str, label: &str, kind: &str) -> Field {
    Field {
        key: key.into(),
        label: label.into(),
        kind: kind.into(),
        scope: FieldScope::User,
        personal: false,
        required: true,
        secret: false,
        default_value: None,
    }
}

fn with_changes() -> Result<Project, Error> {
    let changes = joy::status_changes(SINCE_THE_BEGINNING)?;
    Ok(Project {
        changes: changes
            .into_iter()
            .map(|c| StatusChange {
                item: c.item,
                at: c.at,
                to: c.to,
            })
            .collect(),
        ..items_and_milestones()?
    })
}

fn with_members() -> Result<Project, Error> {
    Ok(Project {
        members: joy::members()?
            .into_iter()
            .map(|m| Member {
                id: m.id,
                name: m.name,
                email: m.email,
            })
            .collect(),
        ..items_and_milestones()?
    })
}

fn items_and_milestones() -> Result<Project, Error> {
    Ok(Project {
        items: joy::items()?
            .into_iter()
            .map(|i| Item {
                id: i.id,
                kind: i.kind,
                status: i.status,
                priority: i.priority,
                milestone: i.milestone,
                assignees: i.assignees,
                tags: i.tags,
                effort: i.effort,
                created: i.created,
            })
            .collect(),
        milestones: milestones()?,
        ..Project::default()
    })
}

fn milestones() -> Result<Vec<Milestone>, Error> {
    Ok(joy::milestones()?
        .into_iter()
        .map(|m| Milestone {
            id: m.id,
            title: m.title,
            date: m.date,
        })
        .collect())
}

joy_plugin_sdk::export_plugin!(Bi);
