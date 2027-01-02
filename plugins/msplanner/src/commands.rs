// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a person and joy's apps ask of the plugin.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat};

use crate::auth;
use crate::graph::{Budget, Graph};
use crate::host::{Error, Host, Line};
use crate::store::{forget_account, links, Rest, State};
use crate::sync::{self, End, Report};

/// The setting for everybody: the id of the plan.
pub const PLAN: &str = "plan";
/// The personal setting: the minutes between two looks at Planner.
pub const INTERVAL: &str = "interval";
pub const INTERVAL_DEFAULT: u64 = 5;
const INTERVAL_MOST: u64 = 24 * 60;

/// The commands and what each does.
pub const COMMANDS: [(&str, &str); 4] = [
    (
        "login",
        "Sign in with a Microsoft account, for this project",
    ),
    ("logout", "Remove this project's Microsoft sign-in"),
    (
        "status",
        "Who is signed in, which plan is used, and the last sync",
    ),
    ("sync", "Sync now, in both directions"),
];

/// What joy asks the choices of to learn who is signed in.
const ACCOUNT: &str = "account";

const LOCK: &str = "sync";

/// How long one wake-up may work, and how long a person's command.
const WAKE_WORKS: Duration = Duration::from_secs(20);
const COMMAND_WORKS: Duration = Duration::from_secs(8 * 60);

/// A person's command lets a wake-up finish its part.
const COMMAND_WAITS: Duration = Duration::from_secs(30);

/// When to try again while nobody answers.
const OFFLINE_RESTS_MS: u64 = 60 * 1000;

fn shown(account: &auth::Account) -> String {
    match account.expired {
        true => format!("{}, expired", account.name),
        false => account.name.clone(),
    }
}

/// One call of the plugin.
pub struct Call<'a> {
    pub host: &'a dyn Host,
    pub client_id: &'a str,
}

impl Call<'_> {
    pub fn run(&self, command: &str) -> Result<Vec<Line>, Error> {
        match command {
            "login" => self.login(),
            "logout" => self.logout(),
            "status" => self.status(),
            "sync" => self.sync(),
            other => Err(Error::Invalid(format!(
                "MS Planner has no command \"{other}\""
            ))),
        }
    }

    fn login(&self) -> Result<Vec<Line>, Error> {
        let name = auth::login(self.host, self.client_id)?;
        forget_account(self.host)?;
        Ok(vec![Line::Text(format!(
            "Signed in to Microsoft as {name}, for this project."
        ))])
    }

    fn logout(&self) -> Result<Vec<Line>, Error> {
        let was = auth::logout(self.host)?;
        forget_account(self.host)?;
        Ok(vec![Line::Text(match was {
            Some(name) => format!("Signed out of Microsoft as {name}, for this project."),
            None => "Nobody was signed in to Microsoft for this project.".into(),
        })])
    }

    fn status(&self) -> Result<Vec<Line>, Error> {
        let account = match auth::account(self.host)? {
            Some(account) => shown(&account),
            None => "not signed in".into(),
        };
        let mut lines = vec![Line::Value {
            label: "Microsoft account",
            value: account,
        }];
        let plan = self.plan().ok();
        let encrypted = match &plan {
            Some(plan) => self.encrypted_with_task(plan)?,
            None => 0,
        };
        let state = match &plan {
            Some(plan) => State::load(self.host, plan)?,
            None => State::default(),
        };
        lines.push(Line::Value {
            label: "Plan",
            value: match plan {
                Some(plan) if state.plan_title.is_empty() => plan,
                Some(_) => state.plan_title,
                None => "none chosen".into(),
            },
        });
        lines.push(Line::Value {
            label: "Last sync",
            value: match state.asked {
                0 => "never on this machine".into(),
                asked => moment(asked),
            },
        });
        if encrypted > 0 {
            lines.push(Line::Value {
                label: "Encrypted items with a task",
                value: format!(
                    "{encrypted}, not synced any more; their earlier text is still in Planner"
                ),
            });
        }
        if let Some(error) = state.rest.and_then(|rest| rest.error) {
            lines.push(Line::Value {
                label: "Problem",
                value: error.text().to_string(),
            });
        }
        Ok(lines)
    }

    fn encrypted_with_task(&self, plan: &str) -> Result<usize, Error> {
        let links = links(self.host, plan)?;
        let encrypted = self.host.encrypted_items()?;
        Ok(encrypted
            .iter()
            .filter(|id| links.get(*id).is_some_and(|link| !link.gone))
            .count())
    }

    fn sync(&self) -> Result<Vec<Line>, Error> {
        let plan = self.plan()?;
        if !self.host.lock(LOCK, COMMAND_WAITS) {
            return Err(Error::Unavailable(
                "another sync of this project is running on this machine; try again in a moment"
                    .into(),
            ));
        }
        let result = self.sync_locked(&plan);
        self.host.unlock(LOCK);
        result
    }

    fn sync_locked(&self, plan: &str) -> Result<Vec<Line>, Error> {
        let mut state = State::load(self.host, plan)?;
        let budget = Budget::new(self.host, COMMAND_WORKS, true);
        let graph = Graph::new(self.host, self.client_id, budget);
        if let Some(Rest { until, error: None }) = state.rest {
            if graph.wait_until(until).is_err() {
                return Ok(vec![wait_line(until)]);
            }
        }
        let goes_on = state.round.is_some();
        let (mut report, mut end) = sync::everything(self.host, &graph, &mut state);
        if goes_on && end == End::Done {
            let (more, then) = sync::everything(self.host, &graph, &mut state);
            report = sum(report, more);
            end = then;
        }
        let mut lines = report_lines(&report);
        match &end {
            End::Done => {}
            End::Unfinished => lines.push(Line::Text(
                "Not finished yet: `joy msplanner sync` goes on where it stopped.".into(),
            )),
            End::Paused(until) => lines.push(wait_line(*until)),
            End::Failed(_) => {}
        }
        self.rest_after(end, &mut state)?;
        Ok(lines)
    }

    /// Joy's wake-up call: about once a second while the project is open.
    pub fn wake(&self) -> Result<(), Error> {
        let plan = self.plan()?;
        let state = State::load(self.host, &plan)?;
        if let Some(rest) = state
            .rest
            .as_ref()
            .filter(|rest| rest.until > self.host.now())
        {
            return rest.error.clone().map_or(Ok(()), Err);
        }
        if self.due(&state) == Due::Nothing || !self.host.lock(LOCK, Duration::ZERO) {
            return Ok(());
        }
        let result = self.wake_locked(&plan);
        self.host.unlock(LOCK);
        result
    }

    fn wake_locked(&self, plan: &str) -> Result<(), Error> {
        let mut state = State::load(self.host, plan)?;
        let budget = Budget::new(self.host, WAKE_WORKS, false);
        let graph = Graph::new(self.host, self.client_id, budget);
        let (_, end) = match self.due(&state) {
            Due::Nothing => return Ok(()),
            Due::Everything => sync::everything(self.host, &graph, &mut state),
            Due::JoyChanges => sync::joy_changes(self.host, &graph, &mut state),
        };
        self.rest_after(end, &mut state)
    }

    fn due(&self, state: &State) -> Due {
        let next = state.asked + self.interval_ms();
        if state.round.is_some() || self.host.now() >= next {
            Due::Everything
        } else if state.seen != self.host.state_id() {
            Due::JoyChanges
        } else {
            Due::Nothing
        }
    }

    /// Notes until when nothing is tried, and passes an error on.
    fn rest_after(&self, end: End, state: &mut State) -> Result<(), Error> {
        let now = self.host.now();
        let (rest, result) = match end {
            End::Done | End::Unfinished => (None, Ok(())),
            End::Paused(until) => (Some(Rest { until, error: None }), Ok(())),
            End::Failed(error) => {
                let pause = match error {
                    Error::Unreachable(_) => OFFLINE_RESTS_MS,
                    _ => self.interval_ms(),
                };
                let rest = Rest {
                    until: now + pause,
                    error: Some(error.clone()),
                };
                (Some(rest), Err(error))
            }
        };
        state.rest = rest;
        let saved = state.save(self.host);
        result.and(saved)
    }

    fn plan(&self) -> Result<String, Error> {
        self.host
            .setting(PLAN)
            .map(|plan| plan.trim().to_string())
            .filter(|plan| !plan.is_empty())
            .ok_or_else(|| {
                Error::Unavailable(
                    "no plan is chosen for this project yet; a manager chooses it in the settings \
                     of MS Planner"
                        .into(),
                )
            })
    }

    fn interval_ms(&self) -> u64 {
        self.host
            .setting(INTERVAL)
            .and_then(|text| minutes(&text))
            .unwrap_or(INTERVAL_DEFAULT)
            * 60
            * 1000
    }

    /// The person's plans whose title holds `query`: id and title. Or the
    /// account that is signed in.
    pub fn choices(&self, key: &str, query: Option<&str>) -> Result<Vec<(String, String)>, Error> {
        if key == ACCOUNT {
            let account = auth::account(self.host)?;
            return Ok(account
                .map(|one| (one.name.clone(), shown(&one)))
                .into_iter()
                .collect());
        }
        if key != PLAN {
            return Ok(Vec::new());
        }
        let query = query.unwrap_or_default().trim().to_lowercase();
        let mut plans: Vec<(String, String)> = self
            .question()
            .plans()?
            .into_iter()
            .filter(|plan| plan.title.to_lowercase().contains(&query))
            .map(|plan| (plan.id, plan.title))
            .collect();
        plans.sort_by_key(|(_, title)| title.to_lowercase());
        Ok(plans)
    }

    /// Whether the setting takes the value.
    pub fn check(&self, key: &str, value: &str) -> Result<(), Error> {
        match key {
            PLAN => self.check_plan(value.trim()),
            INTERVAL => minutes(value).map(drop).ok_or_else(|| {
                Error::Invalid(format!(
                    "the interval is a whole number of minutes from 1 to {INTERVAL_MOST}"
                ))
            }),
            other => Err(Error::Invalid(format!(
                "MS Planner has no setting \"{other}\""
            ))),
        }
    }

    fn check_plan(&self, id: &str) -> Result<(), Error> {
        use crate::graph::Problem;
        let graph = self.question();
        if !id.is_empty() {
            match graph.plan(id) {
                Ok(_) => return Ok(()),
                Err(Problem::NotFound | Problem::Refused(_)) => {}
                Err(problem) => return Err(problem.into()),
            }
        }
        let plans = graph.plans()?;
        if plans.is_empty() {
            return Err(Error::Invalid(
                "this Microsoft account sees no plan with this id, nor any other".into(),
            ));
        }
        let known: Vec<String> = plans
            .iter()
            .map(|plan| format!("{} ({})", plan.id, plan.title))
            .collect();
        Err(Error::Invalid(format!(
            "this Microsoft account sees no plan with this id; its plans are {}",
            known.join(", ")
        )))
    }

    fn question(&self) -> Graph<'_> {
        Graph::new(self.host, self.client_id, Budget::of_a_question(self.host))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Due {
    Nothing,
    JoyChanges,
    Everything,
}

fn minutes(text: &str) -> Option<u64> {
    text.trim()
        .parse()
        .ok()
        .filter(|minutes| (1..=INTERVAL_MOST).contains(minutes))
}

fn moment(at: u64) -> String {
    i64::try_from(at)
        .ok()
        .and_then(DateTime::from_timestamp_millis)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn wait_line(until: u64) -> Line {
    Line::Text(format!(
        "Microsoft asks to wait until {}; after that `joy msplanner sync` goes on where it stopped.",
        moment(until)
    ))
}

fn sum(mut one: Report, other: Report) -> Report {
    one.to_planner += other.to_planner;
    one.from_planner += other.from_planner;
    one.created_in_planner += other.created_in_planner;
    one.created_in_joy += other.created_in_joy;
    one.deleted_in_planner += other.deleted_in_planner;
    for note in other.notes {
        if !one.notes.contains(&note) {
            one.notes.push(note);
        }
    }
    one
}

fn report_lines(report: &Report) -> Vec<Line> {
    let mut lines = vec![
        Line::Text(format!(
            "To Planner: {} changed, {} created.",
            report.to_planner, report.created_in_planner
        )),
        Line::Text(format!(
            "From Planner: {} changed, {} created.",
            report.from_planner, report.created_in_joy
        )),
    ];
    if report.deleted_in_planner > 0 {
        lines.push(Line::Text(format!(
            "No longer in Planner: {}. Such a task comes back when its item changes.",
            report.deleted_in_planner
        )));
    }
    lines.extend(
        report
            .notes
            .iter()
            .map(|note| Line::Text(format!("Note: {note}."))),
    );
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interval_is_a_whole_number_of_minutes() {
        assert_eq!(minutes(" 5 "), Some(5));
        assert_eq!(minutes("1440"), Some(1440));
        for wrong in ["0", "-1", "1.5", "1441", "soon", ""] {
            assert_eq!(minutes(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn a_report_says_what_happened_and_what_could_not() {
        let report = Report {
            from_planner: 2,
            deleted_in_planner: 1,
            notes: vec!["TP-0001-AB: no".into()],
            ..Report::default()
        };
        let lines = report_lines(&report);
        assert_eq!(
            lines[1],
            Line::Text("From Planner: 2 changed, 0 created.".into())
        );
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3], Line::Text("Note: TP-0001-AB: no.".into()));
    }
}
