// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What a person and joy's apps ask of the plugin.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat};

use crate::auth::{self, Entra, Rights, SignedIn, Step, CLIENT_ID};
use crate::graph::{Budget, Graph};
use crate::host::{Error, Host, Line};
use crate::plan_link::{is_guid, PlanLink};
use crate::store::{forget_account, links, Rest, State};
use crate::sync::{self, End, Report};

/// The setting for everybody: the link to the plan, or its id.
pub const PLAN: &str = "plan";
/// The personal setting: the minutes between two looks at Planner.
pub const INTERVAL: &str = "interval";
pub const INTERVAL_DEFAULT: u64 = 5;
const INTERVAL_MOST: u64 = 24 * 60;

pub const COMMANDS: [&str; 4] = ["login", "logout", "status", "sync"];

/// The argument of `login` that asks for all rights at once.
pub const ALL_RIGHTS: &str = "all-rights";
/// Opens the browser and ends, without waiting for the person.
const START: &str = "start";
/// The query the browser came back with after `start`.
const RETURNED: &str = "returned";

/// What joy asks the choices of to learn who is signed in.
const ACCOUNT: &str = "account";

const APPROVAL_MISSING: &str =
    "Your company has to approve MS Planner once. Until then nothing is \
                                synced; after that the sync starts by itself.";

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
}

/// How the plugin stands for the project and the person, each with a sentence
/// that says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    Ready(String),
    /// A setting is missing.
    NeedsSetup(String),
    NeedsSignIn(String),
    /// The company has not approved yet.
    Pending {
        sentence: String,
        lines: Vec<Line>,
        /// Whether the person has to sign in again after the approval.
        then_sign_in: bool,
    },
    Unknown(String),
}

impl Call<'_> {
    pub fn run(&self, command: &str, args: &[(String, String)]) -> Result<Vec<Line>, Error> {
        match command {
            "login" => self.login(args),
            "logout" => self.logout(),
            "status" => self.status(),
            "sync" => self.sync(),
            other => Err(Error::Invalid(format!(
                "MS Planner has no command \"{other}\""
            ))),
        }
    }

    fn entra(&self) -> Entra<'_> {
        Entra {
            host: self.host,
            client_id: auth::client_id(self.host),
            tenant: self.plan().ok().and_then(|plan| plan.tenant),
        }
    }

    fn login(&self, args: &[(String, String)]) -> Result<Vec<Line>, Error> {
        let entra = self.entra();
        let all_rights = arg(args, ALL_RIGHTS) == Some("true");
        let Some(SignedIn { name, rights }) = entra.login(step(args)?, all_rights)? else {
            return Ok(vec![Line::Text(
                "The sign-in to Microsoft has started.".into(),
            )]);
        };
        forget_account(self.host)?;
        let mut lines = vec![Line::Text(format!(
            "Signed in to Microsoft as {name}, for this project."
        ))];
        match rights {
            Ok(Rights::Granted(_)) => {}
            Ok(Rights::Missing) => {
                lines.push(Line::Text(APPROVAL_MISSING.into()));
                lines.extend(entra.pending(&entra.usable()?));
            }
            Err(error) => lines.push(Line::Text(unchecked(&error))),
        }
        Ok(lines)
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
        let standing = self.standing()?;
        let account = match auth::account(self.host)? {
            Some(account) => shown(&account),
            None => "not signed in".into(),
        };
        let mut lines = vec![Line::Value {
            label: "Microsoft account",
            value: account,
        }];
        let plan = self.plan().ok().map(|plan| plan.id);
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
        let problem = match &standing {
            Standing::Ready(_) => state
                .rest
                .and_then(|rest| rest.error)
                .map(|error| error.text().to_string()),
            Standing::Pending { .. } => None,
            Standing::NeedsSetup(text) | Standing::NeedsSignIn(text) | Standing::Unknown(text) => {
                Some(text.clone())
            }
        };
        if let Some(value) = problem {
            lines.push(Line::Value {
                label: "Problem",
                value,
            });
        }
        if let Standing::Pending {
            sentence,
            lines: more,
            ..
        } = standing
        {
            lines.push(Line::Value {
                label: "Approval",
                value: "pending".into(),
            });
            lines.push(Line::Text(sentence));
            lines.extend(more);
        }
        Ok(lines)
    }

    /// Asks Microsoft at most once, for a new token where the kept one is
    /// spent.
    pub fn standing(&self) -> Result<Standing, Error> {
        let entra = self.entra();
        if let Err(error) = entra.client_id() {
            return Ok(Standing::NeedsSetup(sentence(error.text())));
        }
        if auth::account(self.host)?.is_none() {
            if let Some(lines) = entra.blocked()? {
                return Ok(Standing::Pending {
                    sentence: "Your company has to approve MS Planner before anybody can sign in. \
                               Sign in again after that."
                        .into(),
                    lines,
                    then_sign_in: true,
                });
            }
        }
        let account = match entra.usable() {
            Ok(account) => account,
            Err(error) => return Ok(stands_with(&error)),
        };
        match entra.rights() {
            Ok(Rights::Granted(_)) => {}
            Ok(Rights::Missing) => {
                return Ok(Standing::Pending {
                    sentence: APPROVAL_MISSING.into(),
                    lines: entra.pending(&account),
                    then_sign_in: false,
                })
            }
            Err(error) => return Ok(stands_with(&error)),
        }
        Ok(match self.plan() {
            Ok(_) => Standing::Ready(format!("Signed in to Microsoft as {}.", account.name)),
            Err(error) => Standing::NeedsSetup(sentence(error.text())),
        })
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
        let plan = self.plan()?.id;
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
        let graph = Graph::new(self.entra(), budget);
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
        let plan = self.plan()?.id;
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
        let graph = Graph::new(self.entra(), budget);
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

    fn plan(&self) -> Result<PlanLink, Error> {
        let plan = self.host.setting(PLAN).unwrap_or_default();
        match plan.trim() {
            "" => Err(Error::Unavailable(
                "no plan is chosen for this project yet; a manager chooses it in the settings of \
                 MS Planner"
                    .into(),
            )),
            plan => plan_of(plan),
        }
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
            CLIENT_ID if is_guid(value.trim()) => Ok(()),
            CLIENT_ID => Err(Error::Invalid(
                "this is no client ID; Microsoft shows it as \"Application (client) ID\" in the \
                 registration"
                    .into(),
            )),
            PLAN => self.check_plan(value),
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

    /// A plan nobody can look up yet, because the approval is missing or the
    /// account belongs to another company, is taken as it is.
    fn check_plan(&self, text: &str) -> Result<(), Error> {
        use crate::graph::Problem;
        let plan = plan_of(text)?;
        let entra = Entra {
            tenant: None,
            ..self.entra()
        };
        if auth::account(self.host)?.is_none() && entra.blocked()?.is_some() {
            return Ok(());
        }
        let account = entra.usable()?;
        let entra = Entra {
            tenant: plan.tenant,
            ..entra
        };
        if !entra.is_of(&account.tenant) || entra.rights()? == Rights::Missing {
            return Ok(());
        }
        let graph = Graph::new(entra, Budget::of_a_question(self.host));
        match graph.plan(&plan.id) {
            Ok(_) => return Ok(()),
            Err(Problem::NotFound | Problem::Refused(_)) => {}
            Err(problem) => return Err(problem.into()),
        }
        let plans = graph.plans()?;
        if plans.is_empty() {
            return Err(Error::Invalid(
                "this Microsoft account does not see this plan, nor any other".into(),
            ));
        }
        let known: Vec<String> = plans
            .iter()
            .map(|plan| format!("{} ({})", plan.id, plan.title))
            .collect();
        Err(Error::Invalid(format!(
            "this Microsoft account does not see this plan; its plans are {}",
            known.join(", ")
        )))
    }

    fn question(&self) -> Graph<'_> {
        Graph::new(self.entra(), Budget::of_a_question(self.host))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Due {
    Nothing,
    JoyChanges,
    Everything,
}

fn arg<'v>(args: &'v [(String, String)], name: &str) -> Option<&'v str> {
    args.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn step(args: &[(String, String)]) -> Result<Step<'_>, Error> {
    match (arg(args, START) == Some("true"), arg(args, RETURNED)) {
        (false, None) => Ok(Step::Whole),
        (true, None) => Ok(Step::Start),
        (false, Some(query)) => Ok(Step::Returned(query)),
        (true, Some(_)) => Err(Error::Invalid(
            "a sign-in is started or goes on, not both".into(),
        )),
    }
}

fn plan_of(text: &str) -> Result<PlanLink, Error> {
    PlanLink::parse(text).ok_or_else(|| {
        Error::Invalid(
            "this is neither the link to a plan nor the id of one; open the plan in Planner and \
             copy its link"
                .into(),
        )
    })
}

fn stands_with(error: &Error) -> Standing {
    match error {
        Error::NeedsSignIn(text) => Standing::NeedsSignIn(sentence(text)),
        error => Standing::Unknown(sentence(&unchecked(error))),
    }
}

/// The text of an error as a sentence of its own.
fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|first| first.to_uppercase().to_string());
    let text = first.unwrap_or_default() + letters.as_str();
    match text.ends_with('.') {
        true => text,
        false => text + ".",
    }
}

fn unchecked(error: &Error) -> String {
    format!(
        "Could not check whether your company has approved MS Planner: {}",
        error.text()
    )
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
