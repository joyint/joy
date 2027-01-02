// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Microsoft Graph, the part of it that Planner needs. Every change carries
//! the ETag of the read before it; where somebody was in between, the caller
//! reads and merges again.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{json, Value};

use crate::auth::Entra;
use crate::host::{Error, Host, Request, Response};
use crate::query::encoded;

const BASE: &str = "https://graph.microsoft.com/v1.0";

/// The most requests Graph takes in one batch.
pub const BATCH: usize = 20;

/// How long to wait when Microsoft throttles and does not say for how long.
const WAIT_UNKNOWN_S: u64 = 10;

/// Kept free at the end of a call, for what is under way.
const RESERVE_MS: u64 = 5_000;

/// Why a request brought nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Somebody changed the same thing in between.
    Conflict,
    NotFound,
    /// Microsoft does not take this one request.
    Refused(String),
    /// Microsoft wants no request before this moment.
    Throttled(u64),
    /// Nothing else will work either.
    Stop(Error),
}

impl From<Problem> for Error {
    fn from(problem: Problem) -> Error {
        match problem {
            Problem::Conflict => {
                Error::Conflict("somebody changed it in Planner in between".into())
            }
            Problem::NotFound => Error::NotFound("Planner does not know it".into()),
            Problem::Refused(message) => Error::Denied(format!("Microsoft refused: {message}")),
            Problem::Throttled(_) => {
                Error::Unavailable("Microsoft asks to wait a moment; try again later".into())
            }
            Problem::Stop(error) => error,
        }
    }
}

/// How long a call of the plugin may work.
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    until: u64,
    /// Waits for Microsoft where there is time for it.
    patient: bool,
}

impl Budget {
    pub fn new(host: &dyn Host, time: Duration, patient: bool) -> Budget {
        Budget {
            until: host.now() + millis(time),
            patient,
        }
    }

    /// For a question that a person waits for.
    pub fn of_a_question(host: &dyn Host) -> Budget {
        Budget::new(host, Duration::from_secs(20), true)
    }

    pub fn is_spent(&self, host: &dyn Host) -> bool {
        host.now() + RESERVE_MS >= self.until
    }

    fn has_time_until(&self, moment: u64) -> bool {
        self.patient && moment + RESERVE_MS < self.until
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket {
    pub id: String,
    pub name: String,
}

/// A task without its description, which is in [`Details`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub etag: String,
    pub plan: String,
    pub title: String,
    pub bucket: String,
    pub percent: u8,
    pub priority: u8,
    /// The ids of the users assigned.
    pub assigned: Vec<String>,
    pub created_by: Option<String>,
    pub completed_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    pub etag: String,
    pub description: String,
}

pub struct Graph<'a> {
    host: &'a dyn Host,
    entra: Entra<'a>,
    token: RefCell<Option<String>>,
    budget: Budget,
}

impl<'a> Graph<'a> {
    /// Looks for the sign-in with the first request.
    pub fn new(entra: Entra<'a>, budget: Budget) -> Graph<'a> {
        Graph {
            host: entra.host,
            entra,
            token: RefCell::new(None),
            budget,
        }
    }

    pub fn with_token(entra: Entra<'a>, token: &str, budget: Budget) -> Graph<'a> {
        let graph = Graph::new(entra, budget);
        graph.token.replace(Some(token.to_string()));
        graph
    }

    pub fn budget(&self) -> Budget {
        self.budget
    }

    /// Waits until `moment`, or says that there is no time for it.
    pub fn wait_until(&self, moment: u64) -> Result<(), Problem> {
        if !self.budget.has_time_until(moment) {
            return Err(Problem::Throttled(moment));
        }
        while self.host.now() < moment {
            if self.host.cancelled() {
                return Err(Problem::Throttled(moment));
            }
            let left = moment.saturating_sub(self.host.now());
            self.host.sleep(Duration::from_millis(left.min(1000)));
        }
        Ok(())
    }

    fn throttled(&self, seconds: Option<&str>) -> Result<(), Problem> {
        let seconds = seconds
            .and_then(|text| text.trim().parse::<u64>().ok())
            .unwrap_or(WAIT_UNKNOWN_S);
        self.wait_until(self.host.now() + seconds * 1000)
    }

    fn token(&self) -> Result<String, Problem> {
        if let Some(token) = self.token.borrow().as_ref() {
            return Ok(token.clone());
        }
        let token = self.entra.token().map_err(Problem::Stop)?;
        self.token.replace(Some(token.clone()));
        Ok(token)
    }

    fn call(
        &self,
        method: &'static str,
        path: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
    ) -> Result<Response, Problem> {
        let mut renewed = false;
        loop {
            let mut headers = vec![
                ("Authorization", format!("Bearer {}", self.token()?)),
                ("Accept", "application/json".into()),
            ];
            if body.is_some() {
                headers.push(("Content-Type", "application/json".into()));
                headers.push(("Prefer", "return=representation".into()));
            }
            if let Some(etag) = if_match {
                headers.push(("If-Match", etag.to_string()));
            }
            let answer = self
                .host
                .send(&Request {
                    method,
                    url: format!("{BASE}{path}"),
                    headers,
                    body: body.map(|b| b.to_string().into_bytes()).unwrap_or_default(),
                })
                .map_err(Problem::Stop)?;
            match answer.status {
                200..=299 => return Ok(answer),
                401 if !renewed => {
                    renewed = true;
                    let token = self.entra.renew().map_err(Problem::Stop)?;
                    self.token.replace(Some(token));
                }
                429 | 503 => self.throttled(answer.header("Retry-After"))?,
                status => return Err(problem(status, answer.json().as_ref())),
            }
        }
    }

    fn get(&self, path: &str) -> Result<Value, Problem> {
        self.call("GET", path, None, None)?
            .json()
            .ok_or_else(unreadable)
    }

    /// Every object of a collection, page by page.
    fn list(&self, path: &str) -> Result<Vec<Value>, Problem> {
        let mut all = Vec::new();
        let mut path = path.to_string();
        loop {
            let mut page = self.get(&path)?;
            match page.get_mut("value").map(Value::take) {
                Some(Value::Array(values)) => all.extend(values),
                _ => return Err(unreadable()),
            }
            let Some(next) = page.get("@odata.nextLink").and_then(Value::as_str) else {
                return Ok(all);
            };
            path = next.strip_prefix(BASE).ok_or_else(unreadable)?.to_string();
        }
    }

    /// The signed-in account's address.
    pub fn me(&self) -> Result<String, Problem> {
        let me = self.get("/me?$select=mail,userPrincipalName")?;
        Ok(match text(&me, "mail") {
            mail if mail.is_empty() => text(&me, "userPrincipalName"),
            mail => mail,
        })
    }

    /// The id of the company the account is signed in to.
    pub fn organization(&self) -> Result<String, Problem> {
        self.list("/organization?$select=id")?
            .first()
            .map(|organization| text(organization, "id"))
            .filter(|id| !id.is_empty())
            .ok_or_else(unreadable)
    }

    /// The plans the account sees.
    pub fn plans(&self) -> Result<Vec<Plan>, Problem> {
        Ok(self
            .list("/me/planner/plans")?
            .iter()
            .map(plan_of)
            .collect())
    }

    pub fn plan(&self, id: &str) -> Result<Plan, Problem> {
        let path = format!("/planner/plans/{}", encoded(id));
        Ok(plan_of(&self.get(&path)?))
    }

    pub fn buckets(&self, plan: &str) -> Result<Vec<Bucket>, Problem> {
        let path = format!("/planner/plans/{}/buckets", encoded(plan));
        Ok(self.list(&path)?.iter().map(bucket_of).collect())
    }

    pub fn create_bucket(&self, plan: &str, name: &str) -> Result<Bucket, Problem> {
        let body = json!({ "name": name, "planId": plan, "orderHint": " !" });
        let made = self.call("POST", "/planner/buckets", Some(&body), None)?;
        Ok(bucket_of(&made.json().ok_or_else(unreadable)?))
    }

    pub fn tasks(&self, plan: &str) -> Result<Vec<Task>, Problem> {
        let path = format!("/planner/plans/{}/tasks", encoded(plan));
        Ok(self.list(&path)?.iter().map(task_of).collect())
    }

    pub fn task(&self, id: &str) -> Result<Task, Problem> {
        let path = format!("/planner/tasks/{}", encoded(id));
        Ok(task_of(&self.get(&path)?))
    }

    pub fn details(&self, task: &str) -> Result<Details, Problem> {
        Ok(details_of(&self.get(&details_path(task))?))
    }

    /// The details of up to [`BATCH`] tasks, in their order; `None` for a task
    /// that is gone.
    pub fn details_of_all(&self, tasks: &[&str]) -> Result<Vec<Option<Details>>, Problem> {
        if tasks.is_empty() {
            return Ok(Vec::new());
        }
        let requests: Vec<Value> = tasks
            .iter()
            .enumerate()
            .map(|(at, task)| {
                json!({ "id": at.to_string(), "method": "GET", "url": details_path(task) })
            })
            .collect();
        let body = json!({ "requests": requests });
        'again: loop {
            let answer = self
                .call("POST", "/$batch", Some(&body), None)?
                .json()
                .ok_or_else(unreadable)?;
            let answers: BTreeMap<String, &Value> = answer
                .get("responses")
                .and_then(Value::as_array)
                .ok_or_else(unreadable)?
                .iter()
                .map(|one| (text(one, "id"), one))
                .collect();
            let mut all = Vec::with_capacity(tasks.len());
            for at in 0..tasks.len() {
                let one = answers.get(&at.to_string()).ok_or_else(unreadable)?;
                let status = one.get("status").and_then(Value::as_u64).unwrap_or(0);
                let body = one.get("body");
                match status {
                    200..=299 => all.push(Some(details_of(body.ok_or_else(unreadable)?))),
                    404 => all.push(None),
                    429 | 503 => {
                        self.throttled(longest_wait(answers.values().copied()).as_deref())?;
                        continue 'again;
                    }
                    status => {
                        return Err(problem(u16::try_from(status).unwrap_or(500), body));
                    }
                }
            }
            return Ok(all);
        }
    }

    /// Creates a task; Planner makes its details itself.
    pub fn create_task(&self, plan: &str, fields: &Value) -> Result<Task, Problem> {
        let mut body = fields.clone();
        body["planId"] = json!(plan);
        let made = self.call("POST", "/planner/tasks", Some(&body), None)?;
        let task = task_of(&made.json().ok_or_else(unreadable)?);
        match task.id.is_empty() {
            true => Err(unreadable()),
            false => Ok(task),
        }
    }

    /// `fields` has Planner's own names.
    pub fn update_task(&self, task: &Task, fields: &Value) -> Result<(), Problem> {
        let path = format!("/planner/tasks/{}", encoded(&task.id));
        self.call("PATCH", &path, Some(fields), Some(&task.etag))
            .map(drop)
    }

    pub fn update_details(
        &self,
        task: &str,
        etag: &str,
        description: &str,
    ) -> Result<Details, Problem> {
        let body = json!({ "description": description });
        let answer = self.call("PATCH", &details_path(task), Some(&body), Some(etag))?;
        let etag = answer
            .json()
            .map(|json| text(&json, "@odata.etag"))
            .unwrap_or_default();
        if etag.is_empty() {
            return self.details(task);
        }
        Ok(Details {
            etag,
            description: description.to_string(),
        })
    }

    /// The id of the user with this address, `None` when the organisation has
    /// none.
    pub fn user_with(&self, email: &str) -> Result<Option<String>, Problem> {
        let quoted = email.replace('\'', "''");
        let filter = format!("mail eq '{quoted}' or userPrincipalName eq '{quoted}'");
        let path = format!("/users?$select=id&$filter={}", encoded(&filter));
        Ok(self
            .list(&path)?
            .first()
            .map(|user| text(user, "id"))
            .filter(|id| !id.is_empty()))
    }
}

fn details_path(task: &str) -> String {
    format!("/planner/tasks/{}/details", encoded(task))
}

fn longest_wait<'v>(answers: impl Iterator<Item = &'v Value>) -> Option<String> {
    answers
        .filter_map(|one| one.get("headers")?.as_object())
        .flatten()
        .filter(|(name, _)| name.eq_ignore_ascii_case("Retry-After"))
        .filter_map(|(_, value)| match value {
            Value::String(text) => text.trim().parse::<u64>().ok(),
            value => value.as_u64(),
        })
        .max()
        .map(|seconds| seconds.to_string())
}

/// The `assignments` of a task: the users to add, and those to take away.
pub fn assignments(add: &[String], remove: &[String]) -> Value {
    let mut users = serde_json::Map::new();
    for user in add {
        users.insert(
            user.clone(),
            json!({ "@odata.type": "#microsoft.graph.plannerAssignment", "orderHint": " !" }),
        );
    }
    for user in remove {
        users.insert(user.clone(), Value::Null);
    }
    Value::Object(users)
}

fn problem(status: u16, body: Option<&Value>) -> Problem {
    let message = body
        .and_then(|json| json.get("error")?.get("message")?.as_str())
        .and_then(|message| message.lines().next())
        .filter(|message| !message.is_empty())
        .map_or_else(|| format!("it answered {status}"), str::to_string);
    match status {
        401 => Problem::Stop(Error::NeedsSignIn(
            "Microsoft does not accept the sign-in; sign in again with `joy msplanner login`"
                .into(),
        )),
        404 => Problem::NotFound,
        409 | 412 => Problem::Conflict,
        400..=499 => Problem::Refused(message),
        _ => Problem::Stop(Error::Unreachable(format!(
            "Microsoft cannot answer right now: {message}"
        ))),
    }
}

fn unreadable() -> Problem {
    Problem::Stop(Error::Failed(
        "Microsoft answered something that cannot be read".into(),
    ))
}

fn plan_of(value: &Value) -> Plan {
    Plan {
        id: text(value, "id"),
        title: text(value, "title"),
    }
}

fn bucket_of(value: &Value) -> Bucket {
    Bucket {
        id: text(value, "id"),
        name: text(value, "name"),
    }
}

fn details_of(value: &Value) -> Details {
    Details {
        etag: text(value, "@odata.etag"),
        description: text(value, "description").replace("\r\n", "\n"),
    }
}

fn task_of(value: &Value) -> Task {
    let number = |key: &str, missing: u64, most: u64| {
        let number = value.get(key).and_then(Value::as_u64).unwrap_or(missing);
        u8::try_from(number.min(most)).unwrap_or(u8::MAX)
    };
    let user = |key: &str| {
        let id = value.get(key)?.get("user")?.get("id")?.as_str()?;
        (!id.is_empty()).then(|| id.to_string())
    };
    Task {
        id: text(value, "id"),
        etag: text(value, "@odata.etag"),
        plan: text(value, "planId"),
        title: text(value, "title"),
        bucket: text(value, "bucketId"),
        percent: number("percentComplete", 0, 100),
        priority: number("priority", 5, 10),
        assigned: value
            .get("assignments")
            .and_then(Value::as_object)
            .map(|users| users.keys().cloned().collect())
            .unwrap_or_default(),
        created_by: user("createdBy"),
        completed_by: user("completedBy"),
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_reads_its_fields_and_tolerates_what_is_missing() {
        let task = task_of(&json!({
            "id": "t1", "@odata.etag": "W/\"1\"", "title": "Fix", "bucketId": "b1",
            "percentComplete": 50, "priority": 3,
            "assignments": { "u1": { "orderHint": " !" }, "u2": {} },
            "createdBy": { "user": { "id": "u1" } }
        }));
        assert_eq!((task.percent, task.priority), (50, 3));
        assert_eq!(task.assigned, ["u1", "u2"]);
        assert_eq!(task.created_by.as_deref(), Some("u1"));
        let bare = task_of(&json!({ "id": "t2" }));
        assert_eq!((bare.percent, bare.priority), (0, 5));
        assert!(bare.assigned.is_empty());
    }

    #[test]
    fn the_assignments_add_and_take_away() {
        let value = assignments(&["u1".into()], &["u9".into()]);
        assert_eq!(
            value["u1"]["@odata.type"],
            "#microsoft.graph.plannerAssignment"
        );
        assert!(value["u9"].is_null());
    }

    #[test]
    fn a_status_says_what_can_be_done_about_it() {
        let body = json!({ "error": { "message": "Too many tasks.\nTrace" } });
        assert_eq!(
            problem(403, Some(&body)),
            Problem::Refused("Too many tasks.".into())
        );
        assert_eq!(problem(412, None), Problem::Conflict);
        assert_eq!(problem(409, None), Problem::Conflict);
        assert!(matches!(
            problem(401, None),
            Problem::Stop(Error::NeedsSignIn(_))
        ));
        assert!(matches!(
            problem(502, None),
            Problem::Stop(Error::Unreachable(_))
        ));
    }

    #[test]
    fn the_longest_wait_of_a_batch_counts() {
        let answers = [
            json!({ "status": 429, "headers": { "Retry-After": "3" } }),
            json!({ "status": 429, "headers": { "retry-after": "12" } }),
            json!({ "status": 200 }),
        ];
        assert_eq!(longest_wait(answers.iter()).as_deref(), Some("12"));
        assert_eq!(longest_wait(answers[2..].iter()), None);
    }
}
