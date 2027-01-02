// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Microsoft in memory: one plan, its people, and the login server.

use std::collections::{BTreeMap, BTreeSet};

use base64ct::{Base64UrlUnpadded, Encoding};
use msplanner::host::{Request, Response};
use msplanner::query::parameter;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const PLAN: &str = "plan-1";
const GRAPH: &str = "https://graph.microsoft.com/v1.0";
const LOGIN: &str = "https://login.microsoftonline.com/";
/// The company of the plan and of its people.
pub const TENANT: &str = "aaaabbbb-0000-cccc-1111-dddd2222eeee";

#[derive(Debug, Clone, Default)]
pub struct Task {
    pub title: String,
    pub bucket: String,
    pub percent: u64,
    pub priority: u64,
    pub assigned: Vec<String>,
    pub description: String,
    pub etag: u64,
    pub details_etag: u64,
    pub created_by: Option<String>,
    pub completed_by: Option<String>,
}

type Meanwhile = Box<dyn FnOnce(&mut Planner)>;

#[derive(Default)]
pub struct Planner {
    pub buckets: Vec<(String, String)>,
    pub tasks: BTreeMap<String, Task>,
    /// Tasks the list does not name yet.
    pub unlisted: BTreeSet<String>,
    /// Every request as method and path, in order.
    pub requests: Vec<String>,
    /// The bodies of the changes to tasks.
    pub changes: Vec<Value>,
    /// Answers the next requests get instead of their own.
    pub instead: Vec<Response>,
    /// Happens right before the next change is taken.
    pub meanwhile: Option<Meanwhile>,
    /// The details of this many tasks in a batch are throttled.
    pub throttled_in_batch: usize,
    pub token: String,
    pub refresh_refused: Option<&'static str>,
    /// Microsoft's number for the approval that is missing.
    pub not_approved: Option<u64>,
    /// What the sign-in page hands back instead of a code, `None` in it when
    /// the person never comes back.
    pub page: Option<Option<&'static str>>,
    /// The company of the one who signs in, if not the plan's.
    pub other_tenant: Option<&'static str>,
    /// The challenge and the return address of the code handed out.
    signing_in: Option<(String, String)>,
    next: u64,
}

impl Planner {
    pub fn add_bucket(&mut self, name: &str) -> String {
        self.next += 1;
        let id = format!("bucket-{}", self.next);
        self.buckets.push((id.clone(), name.into()));
        id
    }

    pub fn add_task(&mut self, title: &str, bucket: &str) -> String {
        self.next += 1;
        let id = format!("task-{:04}", self.next);
        self.tasks.insert(
            id.clone(),
            Task {
                title: title.into(),
                bucket: bucket.into(),
                priority: 5,
                etag: 1,
                details_etag: 1,
                ..Task::default()
            },
        );
        id
    }

    /// The team changes a task.
    pub fn edit(&mut self, id: &str, change: impl FnOnce(&mut Task)) {
        let task = self.tasks.get_mut(id).unwrap();
        change(task);
        task.etag += 1;
        task.details_etag += 1;
    }

    pub fn bucket_named(&self, name: &str) -> String {
        let found = self.buckets.iter().find(|(_, n)| n == name);
        found
            .unwrap_or_else(|| panic!("the bucket {name}"))
            .0
            .clone()
    }

    pub fn asked(&self, what: &str) -> usize {
        self.requests.iter().filter(|r| r.contains(what)).count()
    }

    pub fn answer(&mut self, request: &Request) -> Response {
        self.requests
            .push(format!("{} {}", request.method, request.url));
        if !self.instead.is_empty() {
            return self.instead.remove(0);
        }
        let header = |name: &str| {
            let found = request.headers.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.as_str())
        };
        if let Some(path) = request.url.strip_prefix(LOGIN) {
            let (_, page) = path.split_once("/oauth2/v2.0").expect("a login page");
            return self.login(page, &String::from_utf8_lossy(&request.body));
        }
        let path = request
            .url
            .strip_prefix(GRAPH)
            .unwrap_or_else(|| panic!("a request to {}", request.url));
        if header("Authorization") != Some(format!("Bearer {}", self.token).as_str()) {
            return error(401, "no good token");
        }
        let body = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        self.graph(request.method, path, &body, header("If-Match"))
    }

    /// The sign-in page: the query it sends the browser back with.
    pub fn browse(&mut self, url: &str) -> Option<String> {
        let (_, query) = url.split_once("/oauth2/v2.0/authorize?").expect("the page");
        let asked = |name: &str| parameter(query, name).unwrap_or_default();
        assert_eq!(asked("response_type"), "code");
        assert_eq!(asked("code_challenge_method"), "S256");
        assert_eq!(asked("prompt"), "select_account");
        self.signing_in = Some((asked("code_challenge"), asked("redirect_uri")));
        let says = self.page.unwrap_or(Some("code=the-code"))?;
        Some(format!("{says}&state={}", asked("state")))
    }

    fn login(&mut self, path: &str, form: &str) -> Response {
        let says = |code: &str| {
            let body =
                json!({ "error": code, "error_description": format!("{code} it is\r\nTrace") });
            json_answer(400, &body)
        };
        let grant = |token: &str| {
            let body = json!({
                "access_token": token, "refresh_token": format!("refresh-{token}"), "expires_in": 3600,
            });
            json_answer(200, &body)
        };
        let sent = |name: &str| parameter(form, name).unwrap_or_default();
        match (path, sent("grant_type").as_str()) {
            ("/token", "authorization_code") => {
                let (challenge, back) = self.signing_in.take().expect("a sign-in");
                let verifier = Sha256::digest(sent("code_verifier").as_bytes());
                assert_eq!(Base64UrlUnpadded::encode_string(&verifier), challenge);
                assert_eq!(sent("redirect_uri"), back);
                self.token = "first".into();
                grant("first")
            }
            ("/token", "refresh_token") => {
                let scope = sent("scope");
                assert_eq!(scope, "Tasks.ReadWrite User.ReadBasic.All offline_access");
                if let Some(number) = self.not_approved {
                    let said = format!("AADSTS{number}: nobody approved it\r\nTrace");
                    let body = json!({
                        "error": "invalid_grant", "error_description": said, "error_codes": [number],
                    });
                    return json_answer(400, &body);
                }
                if let Some(code) = self.refresh_refused {
                    return says(code);
                }
                self.next += 1;
                self.token = format!("token-{}", self.next);
                grant(&self.token)
            }
            _ => error(404, "no such page"),
        }
    }

    fn graph(
        &mut self,
        method: &str,
        path: &str,
        body: &Value,
        if_match: Option<&str>,
    ) -> Response {
        if method == "PATCH" {
            if let Some(meanwhile) = self.meanwhile.take() {
                meanwhile(self);
            }
        }
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let steps: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (method, steps.as_slice()) {
            ("POST", ["$batch"]) => self.batch(body),
            ("GET", ["me"]) => json_answer(200, &json!({ "mail": "alice@example.com" })),
            ("GET", ["organization"]) => {
                let id = self.other_tenant.unwrap_or(TENANT);
                json_answer(200, &json!({ "value": [{ "id": id }] }))
            }
            ("GET", ["me", "planner", "plans"]) => json_answer(
                200,
                &json!({ "value": [
                    { "id": PLAN, "title": "Product A" },
                    { "id": "plan-2", "title": "Kitchen" },
                ] }),
            ),
            ("GET", ["planner", "plans", PLAN]) => {
                json_answer(200, &json!({ "id": PLAN, "title": "Product A" }))
            }
            ("GET", ["planner", "plans", PLAN, "buckets"]) => {
                let all: Vec<Value> = self
                    .buckets
                    .iter()
                    .map(|(id, name)| json!({ "id": id, "name": name }))
                    .collect();
                json_answer(200, &json!({ "value": all }))
            }
            ("POST", ["planner", "buckets"]) => {
                let name = body["name"].as_str().unwrap().to_string();
                let id = self.add_bucket(&name);
                json_answer(201, &json!({ "id": id, "name": name }))
            }
            ("GET", ["planner", "plans", PLAN, "tasks"]) => self.page_of_tasks(query),
            ("POST", ["planner", "tasks"]) => {
                let id = self.add_task(
                    body["title"].as_str().unwrap(),
                    body["bucketId"].as_str().unwrap(),
                );
                let task = self.tasks.get_mut(&id).unwrap();
                task.percent = body["percentComplete"].as_u64().unwrap();
                task.priority = body["priority"].as_u64().unwrap();
                task.assigned = body["assignments"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect();
                json_answer(201, &self.task_json(&id))
            }
            ("GET", ["planner", "tasks", id]) if self.tasks.contains_key(*id) => {
                json_answer(200, &self.task_json(id))
            }
            ("GET", ["planner", "tasks", id, "details"]) if self.tasks.contains_key(*id) => {
                json_answer(200, &self.details_json(id))
            }
            ("PATCH", ["planner", "tasks", id]) if self.tasks.contains_key(*id) => {
                let task = self.tasks.get_mut(*id).unwrap();
                if if_match != Some(format!("W/\"{}\"", task.etag).as_str()) {
                    return error(412, "precondition failed");
                }
                change_task(task, body);
                self.changes.push(body.clone());
                json_answer(200, &self.task_json(id))
            }
            ("PATCH", ["planner", "tasks", id, "details"]) if self.tasks.contains_key(*id) => {
                let task = self.tasks.get_mut(*id).unwrap();
                if if_match != Some(format!("W/\"d{}\"", task.details_etag).as_str()) {
                    return error(412, "precondition failed");
                }
                task.description = body["description"].as_str().unwrap().replace('\n', "\r\n");
                task.details_etag += 1;
                json_answer(200, &self.details_json(id))
            }
            ("GET", ["users"]) => {
                let known = ["alice", "bob", "carol"];
                let found: Vec<Value> = known
                    .iter()
                    .filter(|name| query.contains(&format!("%27{name}%40example.com%27")))
                    .map(|name| json!({ "id": format!("u-{name}") }))
                    .collect();
                json_answer(200, &json!({ "value": found }))
            }
            _ => error(404, "not found"),
        }
    }

    fn batch(&mut self, body: &Value) -> Response {
        let requests = body["requests"].as_array().unwrap().clone();
        assert!(requests.len() <= 20, "a batch takes 20 requests");
        let mut answers: Vec<Value> = requests
            .iter()
            .map(|one| {
                let url = one["url"].as_str().unwrap();
                let id = url.split('/').nth(3).unwrap();
                let (status, headers, body) = if self.throttled_in_batch > 0 {
                    self.throttled_in_batch -= 1;
                    (429, json!({ "Retry-After": "7" }), json!({}))
                } else if self.tasks.contains_key(id) {
                    (200, json!({}), self.details_json(id))
                } else {
                    (404, json!({}), json!({}))
                };
                json!({ "id": one["id"], "status": status, "headers": headers, "body": body })
            })
            .collect();
        answers.reverse();
        json_answer(200, &json!({ "responses": answers }))
    }

    /// A hundred tasks a page.
    fn page_of_tasks(&self, query: &str) -> Response {
        let from: usize = query
            .strip_prefix("skip=")
            .map_or(0, |text| text.parse().unwrap());
        let listed: Vec<&String> = self
            .tasks
            .keys()
            .filter(|id| !self.unlisted.contains(*id))
            .collect();
        let page: Vec<Value> = listed
            .iter()
            .skip(from)
            .take(100)
            .map(|id| self.task_json(id))
            .collect();
        let mut answer = json!({ "value": page });
        if listed.len() > from + 100 {
            let next = format!("{GRAPH}/planner/plans/{PLAN}/tasks?skip={}", from + 100);
            answer["@odata.nextLink"] = json!(next);
        }
        json_answer(200, &answer)
    }

    fn task_json(&self, id: &str) -> Value {
        let task = &self.tasks[id];
        let assigned: serde_json::Map<String, Value> = task
            .assigned
            .iter()
            .map(|user| (user.clone(), json!({ "orderHint": " !" })))
            .collect();
        json!({
            "id": id, "@odata.etag": format!("W/\"{}\"", task.etag), "planId": PLAN,
            "title": task.title, "bucketId": task.bucket, "percentComplete": task.percent,
            "priority": task.priority, "assignments": assigned,
            "createdBy": { "user": { "id": task.created_by } },
            "completedBy": { "user": { "id": task.completed_by } },
        })
    }

    fn details_json(&self, id: &str) -> Value {
        let task = &self.tasks[id];
        json!({
            "id": id, "@odata.etag": format!("W/\"d{}\"", task.details_etag),
            "description": task.description,
        })
    }
}

fn change_task(task: &mut Task, body: &Value) {
    if let Some(title) = body["title"].as_str() {
        task.title = title.into();
    }
    if let Some(percent) = body["percentComplete"].as_u64() {
        task.percent = percent;
    }
    if let Some(priority) = body["priority"].as_u64() {
        task.priority = priority;
    }
    if let Some(bucket) = body["bucketId"].as_str() {
        task.bucket = bucket.into();
    }
    for (user, value) in body["assignments"].as_object().into_iter().flatten() {
        task.assigned.retain(|assigned| assigned != user);
        if !value.is_null() {
            task.assigned.push(user.clone());
        }
    }
    task.etag += 1;
}

fn json_answer(status: u16, body: &Value) -> Response {
    Response {
        status,
        headers: Vec::new(),
        body: body.to_string().into_bytes(),
    }
}

pub fn error(status: u16, message: &str) -> Response {
    json_answer(status, &json!({ "error": { "message": message } }))
}

pub fn throttled(seconds: u64) -> Response {
    Response {
        headers: vec![("retry-after".into(), seconds.to_string())],
        ..error(429, "too many requests")
    }
}
