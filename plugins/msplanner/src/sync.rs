// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The sync between the project's items and the tasks of one plan.
//!
//! Every pair of item and task has the values both sides last agreed on. What
//! Planner says differently is its change, which joy merges into the item;
//! what the item then says differently is written to Planner. Planner does not
//! say when a task was changed, so its changes count as made now.
//!
//! A round over everything is done in parts: each pair is stored when it is
//! done, and the next call goes on behind the last one.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::{json, Value};

use crate::graph::{assignments, Bucket, Details, Graph, Problem, Task, BATCH};
use crate::host::{Error, Host, Item, Member, Milestone, Patch};
use crate::mapping::{
    bucket_name, changes, claimed_description, description_for_planner, description_from_planner,
    is_open, mark_of, nearest_percent, own_description, percent_for, planner_priority,
    priority_from_planner, status_from_percent, Mark, Values, NO_MILESTONE,
};
use crate::store::{forget_text, keep_link, links, Link, Round, State, User, Users};

/// For how long a task belongs to whoever claimed it.
pub const CLAIM_MS: u64 = 10 * 60 * 1000;

/// For how long an item waits for Git to bring what was agreed on.
const UNSURE_MS: u64 = 24 * 60 * 60 * 1000;

/// When a person without a Microsoft account is looked up again.
const LOOK_AGAIN_MS: u64 = 24 * 60 * 60 * 1000;

/// How often a pair is merged anew because somebody changes it meanwhile.
const ATTEMPTS: usize = 3;

/// What a sync did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Items whose change went to Planner.
    pub to_planner: usize,
    /// Items that took a change from Planner.
    pub from_planner: usize,
    pub created_in_planner: usize,
    pub created_in_joy: usize,
    pub deleted_in_planner: usize,
    /// What could not be done, one sentence each.
    pub notes: Vec<String>,
}

/// How a sync ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Done,
    /// The time is up or the person stopped it; the next call goes on.
    Unfinished,
    /// Microsoft wants no request before this moment.
    Paused(u64),
    Failed(Error),
}

enum Halt {
    /// Concerns one item or task alone.
    One(String),
    End(End),
}

impl From<Problem> for Halt {
    fn from(problem: Problem) -> Halt {
        match problem {
            Problem::Throttled(until) => Halt::End(End::Paused(until)),
            Problem::Stop(error) => Halt::End(End::Failed(error)),
            other => Halt::One(Error::from(other).text().to_string()),
        }
    }
}

impl From<Error> for Halt {
    fn from(error: Error) -> Halt {
        Halt::End(End::Failed(error))
    }
}

/// What the project says to one change concerns that item alone.
fn of_one(error: Error) -> Halt {
    match error {
        Error::Denied(text)
        | Error::Invalid(text)
        | Error::NotFound(text)
        | Error::Conflict(text) => Halt::One(text),
        other => Halt::End(End::Failed(other)),
    }
}

type Step<T = ()> = Result<T, Halt>;

/// Compares everything, or goes on with the round that is under way.
pub fn everything(host: &dyn Host, graph: &Graph, state: &mut State) -> (Report, End) {
    run(host, graph, state, |sync| sync.everything())
}

/// Brings to Planner what changed in the project. Asks Planner for nothing when
/// no item changed.
pub fn joy_changes(host: &dyn Host, graph: &Graph, state: &mut State) -> (Report, End) {
    run(host, graph, state, |sync| sync.joy_changes())
}

fn run(
    host: &dyn Host,
    graph: &Graph,
    state: &mut State,
    work: impl FnOnce(&mut Sync) -> Step,
) -> (Report, End) {
    let mut sync = Sync {
        host,
        graph,
        state,
        items: BTreeMap::new(),
        encrypted: BTreeSet::new(),
        links: BTreeMap::new(),
        milestones: Vec::new(),
        members: Vec::new(),
        users: Users::default(),
        buckets: Vec::new(),
        report: Report::default(),
    };
    let end = match sync.read_project().and_then(|()| work(&mut sync)) {
        Ok(()) => End::Done,
        Err(Halt::End(end)) => end,
        Err(Halt::One(text)) => End::Failed(Error::Failed(text)),
    };
    (sync.report, end)
}

struct Sync<'a> {
    host: &'a dyn Host,
    graph: &'a Graph<'a>,
    state: &'a mut State,
    items: BTreeMap<String, Item>,
    encrypted: BTreeSet<String>,
    links: BTreeMap<String, Link>,
    milestones: Vec<Milestone>,
    members: Vec<Member>,
    users: Users,
    buckets: Vec<Bucket>,
    report: Report,
}

impl Sync<'_> {
    fn read_project(&mut self) -> Step {
        self.encrypted = self.host.encrypted_items()?.into_iter().collect();
        forget_text(self.host, &self.encrypted)?;
        self.links = links(self.host, &self.state.plan)?;
        self.milestones = self.host.milestones()?;
        self.members = self.host.members()?;
        self.users = Users::load(self.host)?;
        Ok(())
    }

    fn read_items(&mut self) -> Step {
        self.items = self
            .host
            .items()?
            .into_iter()
            .map(|item| (item.id.clone(), item))
            .collect();
        self.recall_gone()
    }

    /// An item without a task that can be read again counts as unchanged.
    fn recall_gone(&mut self) -> Step {
        let readable: Vec<(String, Link)> = self
            .links
            .iter()
            .filter(|(_, link)| link.gone && link.encrypted)
            .filter_map(|(id, link)| {
                let item = self.items.get(id)?;
                let mut link = link.clone();
                link.encrypted = false;
                link.agreed.title.clone_from(&item.title);
                link.agreed.description.clone_from(&item.description);
                Some((id.clone(), link))
            })
            .collect();
        for (id, link) in readable {
            self.keep(&id, link)?;
        }
        Ok(())
    }

    fn read_plan(&mut self) -> Step {
        let plan = self
            .graph
            .plan(&self.state.plan)
            .map_err(|problem| match problem {
                Problem::NotFound | Problem::Refused(_) => Halt::from(Error::NotFound(
                    "the plan of this project does not exist any more, or this Microsoft account \
                     may not see it; a manager chooses another one in the settings of MS Planner"
                        .into(),
                )),
                other => Halt::from(other),
            })?;
        self.state.plan_title = plan.title;
        self.buckets = self.graph.buckets(&plan.id)?;
        Ok(())
    }

    fn joy_changes(&mut self) -> Step {
        let seen = self.host.state_id();
        self.read_items()?;
        if self.items.values().any(|item| self.needs_task(item)) {
            return self.everything();
        }
        let changed: Vec<String> = self
            .items
            .values()
            .filter(|item| {
                self.links
                    .get(&item.id)
                    .is_some_and(|link| !link.gone && link.agreed != Values::of(item))
            })
            .map(|item| item.id.clone())
            .collect();
        if !changed.is_empty() {
            self.read_plan()?;
            self.look_up_members()?;
        }
        for id in changed {
            self.go_on()?;
            let done = self.changed_item(&id);
            self.settle(&id, done)?;
        }
        self.state.seen = seen;
        self.state.save(self.host)?;
        Ok(())
    }

    fn changed_item(&mut self, id: &str) -> Step {
        let Some(link) = self.links.get(id).cloned() else {
            return Ok(());
        };
        match self.read_task(&link.task)? {
            Some((task, details)) => self.pair(id, task, details),
            None => self.gone(id),
        }
    }

    /// The task as it is now, `None` when it is not in the plan any more.
    fn read_task(&self, task: &str) -> Step<Option<(Task, Details)>> {
        let found = self.graph.task(task).and_then(|found| {
            let details = self.graph.details(task)?;
            Ok((found, details))
        });
        match found {
            Ok((task, _)) if task.plan != self.state.plan => Ok(None),
            Ok(found) => Ok(Some(found)),
            Err(Problem::NotFound) => Ok(None),
            Err(problem) => Err(problem.into()),
        }
    }

    fn everything(&mut self) -> Step {
        let round = match self.state.round.clone() {
            Some(round) => round,
            None => Round {
                started: self.host.now(),
                seen: self.host.state_id(),
                after: None,
            },
        };
        self.state.round = Some(round.clone());
        self.state.save(self.host)?;
        self.read_items()?;
        self.read_plan()?;
        let tasks: BTreeMap<String, Task> = self
            .graph
            .tasks(&self.state.plan)?
            .into_iter()
            .map(|task| (task.id.clone(), task))
            .collect();
        self.look_up_members()?;

        let paired = self.pairs(&tasks, round.after.as_deref());
        self.state.save(self.host)?;
        paired?;
        self.tasks_of_encrypted(&tasks)?;
        let named = self.tasks_without_item(&tasks)?;
        self.items_without_task(&named)?;

        self.state.asked = round.started;
        self.state.seen = round.seen;
        self.state.round = None;
        self.state.save(self.host)?;
        Ok(())
    }

    /// Ends this part when its time is up or the person stopped it.
    fn go_on(&self) -> Step {
        if self.host.cancelled() || self.graph.budget().is_spent(self.host) {
            return Err(Halt::End(End::Unfinished));
        }
        Ok(())
    }

    /// A problem with one item is noted, and the sync goes on with the next.
    fn settle(&mut self, about: &str, done: Step) -> Step {
        match done {
            Err(Halt::One(text)) => {
                self.note(format!("{about}: {text}"));
                Ok(())
            }
            other => other,
        }
    }

    fn note(&mut self, sentence: String) {
        if !self.report.notes.contains(&sentence) {
            self.report.notes.push(sentence);
        }
    }

    // --- pairs ------------------------------------------------------------

    fn pairs(&mut self, tasks: &BTreeMap<String, Task>, after: Option<&str>) -> Step {
        let linked: Vec<(String, String)> = self
            .links
            .iter()
            .filter(|(id, link)| {
                !link.gone
                    && self.items.contains_key(*id)
                    && after.is_none_or(|after| id.as_str() > after)
            })
            .map(|(id, link)| (id.clone(), link.task.clone()))
            .collect();
        for part in linked.chunks(BATCH) {
            self.go_on()?;
            let present: Vec<&str> = part
                .iter()
                .map(|(_, task)| task.as_str())
                .filter(|task| tasks.contains_key(*task))
                .collect();
            let mut details: BTreeMap<&str, Details> = BTreeMap::new();
            for (task, found) in present.iter().zip(self.graph.details_of_all(&present)?) {
                details.extend(found.map(|found| (*task, found)));
            }
            for (id, task) in part {
                self.go_on()?;
                let done = match (tasks.get(task), details.get(task.as_str())) {
                    (Some(task), Some(details)) => self.pair(id, task.clone(), details.clone()),
                    _ => self.missing(id, task),
                };
                self.settle(id, done)?;
                if let Some(round) = &mut self.state.round {
                    round.after = Some(id.clone());
                }
            }
            self.state.save(self.host)?;
        }
        Ok(())
    }

    /// A task the list does not name: a fresh one can be missing there for a
    /// while.
    fn missing(&mut self, id: &str, task: &str) -> Step {
        match self.read_task(task)? {
            Some(_) => Ok(()),
            None => self.gone(id),
        }
    }

    /// The task of an encrypted item stays as it is; only its deletion is
    /// noted.
    fn tasks_of_encrypted(&mut self, tasks: &BTreeMap<String, Task>) -> Step {
        let unlisted: Vec<(String, Link)> = self
            .links
            .iter()
            .filter(|(id, link)| {
                !link.gone && self.encrypted.contains(*id) && !tasks.contains_key(&link.task)
            })
            .map(|(id, link)| (id.clone(), link.clone()))
            .collect();
        for (id, link) in unlisted {
            self.go_on()?;
            if self.read_task(&link.task)?.is_none() {
                self.report.deleted_in_planner += 1;
                self.keep(&id, Link { gone: true, ..link })?;
            }
        }
        Ok(())
    }

    fn gone(&mut self, id: &str) -> Step {
        let (Some(item), Some(link)) = (self.items.get(id), self.links.get(id)) else {
            return Ok(());
        };
        let link = Link {
            gone: true,
            agreed: Values::of(item),
            encrypted: false,
            ..link.clone()
        };
        self.report.deleted_in_planner += 1;
        self.keep(id, link)
    }

    /// Merges one item and its task, in both directions.
    fn pair(&mut self, id: &str, mut task: Task, mut details: Details) -> Step {
        for _ in 0..ATTEMPTS {
            if let Some(other) = self.rightful_item(id, &task.id, &details.description) {
                self.note(format!(
                    "{id} and {other} had the same task in Planner; it stays with {other}, \
                     and {id} gets one of its own with its next change"
                ));
                return self.gone(id);
            }
            let (Some(item), Some(mut link)) =
                (self.items.get(id).cloned(), self.links.get(id).cloned())
            else {
                return Ok(());
            };
            if link.encrypted {
                link.encrypted = false;
                link.agreed.title.clone_from(&task.title);
                link.agreed.description = own_description(&details.description);
            }
            let theirs = self.said_by_planner(&link, &task, &details.description);
            let item = if theirs == link.agreed {
                item
            } else {
                self.take(id, &link, &theirs, &task)?
            };
            match self.give(&item, &link, &task, &details)? {
                Given::Nothing => return Ok(()),
                Given::Written => {
                    self.report.to_planner += 1;
                    return Ok(());
                }
                Given::Overtaken => {}
            }
            match self.read_task(&task.id)? {
                Some(now) => (task, details) = now,
                None => return self.gone(id),
            }
        }
        Err(Halt::One(
            "it was changed in Planner again and again while joy wrote it; the next sync merges it"
                .into(),
        ))
    }

    /// The other item `task` belongs to, when several items have it: the one
    /// the task names, else the first.
    fn rightful_item(&self, id: &str, task: &str, description: &str) -> Option<String> {
        let mut sharing = self
            .links
            .iter()
            .filter(|(id, link)| {
                !link.gone
                    && link.task == task
                    && (self.items.contains_key(*id) || self.encrypted.contains(*id))
            })
            .map(|(id, _)| id);
        let first = sharing.next()?;
        let named = match mark_of(description) {
            Mark::Item(named) => Some(named),
            _ => None,
        };
        let rightful = match named {
            Some(named) if &named == first || sharing.any(|id| *id == named) => named,
            _ => first.clone(),
        };
        (rightful != id).then_some(rightful)
    }

    /// The item's values as Planner has them. What Planner cannot say stays as
    /// agreed.
    fn said_by_planner(&self, link: &Link, task: &Task, description: &str) -> Values {
        let agreed = &link.agreed;
        let mut theirs = agreed.clone();
        if !task.title.trim().is_empty() && task.title.trim() != agreed.title.trim() {
            theirs.title = task.title.clone();
        }
        theirs.description = description_from_planner(agreed.description.as_deref(), description);
        theirs.status = status_from_percent(&agreed.status, task.percent);
        theirs.priority = priority_from_planner(&agreed.priority, task.priority);
        let bucket = self.name_of_bucket(&task.bucket);
        if bucket != link.bucket
            && bucket != bucket_name(agreed.milestone.as_deref(), &self.milestones)
        {
            if let Some(milestone) = self.milestone_of_bucket(bucket) {
                theirs.milestone = milestone;
            }
        }
        theirs.assignees.retain(|member| {
            link.absent.contains(member)
                || self
                    .user_of(member)
                    .is_none_or(|user| task.assigned.iter().any(|assigned| assigned == user))
        });
        for member in self.members_assigned(task) {
            if !theirs.assignees.contains(&member) {
                theirs.assignees.push(member);
            }
        }
        theirs
    }

    /// Merges Planner's change into the item and answers the item as it is
    /// then.
    fn take(&mut self, id: &str, link: &Link, theirs: &Values, task: &Task) -> Step<Item> {
        let (patch, base) = changes(&link.agreed, theirs);
        let by = match patch.status.as_deref() {
            Some("closed") => self.member_of(task.completed_by.as_deref()),
            _ => None,
        };
        let written = self
            .host
            .update_item(id, &patch, &base, by.as_deref())
            .map_err(of_one)?;
        if !written.denied.is_empty() {
            self.note(format!(
                "{id}: the project does not let MS Planner change {}; Planner is set back to what \
                 the project says",
                written.denied.join(", ")
            ));
        }
        if written.changed {
            self.report.from_planner += 1;
        }
        self.items.insert(id.to_string(), written.item.clone());
        Ok(written.item)
    }

    /// Writes to Planner what the item says and Planner does not, and keeps
    /// what is agreed on now.
    fn give(&mut self, item: &Item, link: &Link, task: &Task, details: &Details) -> Step<Given> {
        let values = Values::of(item);
        let agreed = self.link_for(item, &task.id);
        let mut given = Given::Nothing;
        let description = description_for_planner(&item.id, &values);
        let fields = self.differing_fields(item, link, task)?;
        if let Some(fields) = &fields {
            match self.graph.update_task(task, fields) {
                Ok(()) => given = Given::Written,
                Err(Problem::Conflict) => return Ok(Given::Overtaken),
                Err(problem) => return Err(problem.into()),
            }
        }
        if description != details.description {
            if fields.is_some() {
                let mut so_far = agreed.clone();
                so_far
                    .agreed
                    .description
                    .clone_from(&link.agreed.description);
                self.keep(&item.id, so_far)?;
            }
            match self
                .graph
                .update_details(&task.id, &details.etag, &description)
            {
                Ok(_) => given = Given::Written,
                Err(Problem::Conflict) => return Ok(Given::Overtaken),
                Err(problem) => return Err(problem.into()),
            }
        }
        self.keep(&item.id, agreed)?;
        Ok(given)
    }

    fn link_for(&self, item: &Item, task: &str) -> Link {
        Link {
            plan: self.state.plan.clone(),
            task: task.to_string(),
            gone: false,
            bucket: bucket_name(item.milestone.as_deref(), &self.milestones),
            agreed: Values::of(item),
            absent: item
                .assignees
                .iter()
                .filter(|member| self.user_of(member).is_none())
                .cloned()
                .collect(),
            encrypted: false,
        }
    }

    fn keep(&mut self, id: &str, link: Link) -> Step {
        self.state.unsure.remove(id);
        if self.links.get(id) != Some(&link) {
            keep_link(self.host, id, &link)?;
            self.links.insert(id.to_string(), link);
        }
        Ok(())
    }

    /// The fields of a task in which it differs from the item, in Planner's
    /// names.
    fn differing_fields(&mut self, item: &Item, link: &Link, task: &Task) -> Step<Option<Value>> {
        let mut fields = serde_json::Map::new();
        if item.title.trim() != task.title.trim() {
            fields.insert("title".into(), json!(item.title));
        }
        let percent = percent_for(&item.status);
        if percent != nearest_percent(task.percent) {
            fields.insert("percentComplete".into(), json!(percent));
        }
        if priority_from_planner(&item.priority, task.priority) != item.priority {
            fields.insert("priority".into(), json!(planner_priority(&item.priority)));
        }
        let wanted = bucket_name(item.milestone.as_deref(), &self.milestones);
        let bucket = self.name_of_bucket(&task.bucket);
        let of_the_team = bucket != link.bucket
            && self.milestone_of_bucket(bucket).is_none()
            && link.agreed.milestone == item.milestone;
        if bucket != wanted && !of_the_team {
            let bucket = self.bucket_named(&wanted)?;
            fields.insert("bucketId".into(), json!(bucket));
        }
        let users = self.users_assigned(item);
        let add: Vec<String> = users
            .iter()
            .filter(|user| !task.assigned.contains(user))
            .cloned()
            .collect();
        let remove: Vec<String> = task
            .assigned
            .iter()
            .filter(|user| !users.contains(user) && self.member_of(Some(user)).is_some())
            .cloned()
            .collect();
        if !add.is_empty() || !remove.is_empty() {
            fields.insert("assignments".into(), assignments(&add, &remove));
        }
        Ok((!fields.is_empty()).then_some(Value::Object(fields)))
    }

    // --- buckets ----------------------------------------------------------

    /// Empty for a bucket the plan does not have.
    fn name_of_bucket(&self, id: &str) -> &str {
        self.buckets
            .iter()
            .find(|bucket| bucket.id == id)
            .map_or("", |bucket| &bucket.name)
    }

    /// The milestone a bucket of this name stands for; `None` for a bucket the
    /// team made for itself.
    fn milestone_of_bucket(&self, name: &str) -> Option<Option<String>> {
        if name == NO_MILESTONE {
            return Some(None);
        }
        self.milestones
            .iter()
            .find(|milestone| milestone.title == name)
            .map(|milestone| Some(milestone.id.clone()))
    }

    fn bucket_named(&mut self, name: &str) -> Step<String> {
        if let Some(bucket) = self.buckets.iter().find(|bucket| bucket.name == name) {
            return Ok(bucket.id.clone());
        }
        let bucket = self.graph.create_bucket(&self.state.plan, name)?;
        let id = bucket.id.clone();
        self.buckets.push(bucket);
        Ok(id)
    }

    // --- people -----------------------------------------------------------

    /// Looks up every member with an address that is not known yet.
    fn look_up_members(&mut self) -> Step {
        let now = self.host.now();
        let missing: BTreeSet<String> = self
            .members
            .iter()
            .filter_map(|member| address(member.email.as_deref()))
            .filter(|email| {
                self.users
                    .0
                    .get(email)
                    .is_none_or(|user| user.id.is_none() && now >= user.at + LOOK_AGAIN_MS)
            })
            .collect();
        let mut refused = false;
        for email in missing {
            let id = if refused {
                None
            } else {
                self.go_on()?;
                match self.graph.user_with(&email) {
                    Ok(id) => id,
                    Err(Problem::Refused(_) | Problem::NotFound) => {
                        refused = true;
                        None
                    }
                    Err(problem) => return Err(problem.into()),
                }
            };
            self.users.0.insert(email, User { id, at: now });
            self.users.save(self.host)?;
        }
        if refused {
            self.note(
                "this Microsoft account may not look up other people, so assignments do not reach \
                 Planner"
                    .into(),
            );
        }
        Ok(())
    }

    fn user_of(&self, member: &str) -> Option<&str> {
        let member = self.members.iter().find(|known| known.id == member)?;
        let email = address(member.email.as_deref())?;
        self.users.0.get(&email)?.id.as_deref()
    }

    fn member_of(&self, user: Option<&str>) -> Option<String> {
        let user = user?;
        self.members
            .iter()
            .find(|member| self.user_of(&member.id) == Some(user))
            .map(|member| member.id.clone())
    }

    fn members_assigned(&self, task: &Task) -> Vec<String> {
        task.assigned
            .iter()
            .filter_map(|user| self.member_of(Some(user)))
            .collect()
    }

    /// The Microsoft users of an item's assignees.
    fn users_assigned(&mut self, item: &Item) -> Vec<String> {
        let mut users = Vec::new();
        for member in &item.assignees {
            match self.user_of(member).map(str::to_string) {
                Some(user) => users.push(user),
                None => self.note(format!(
                    "{member} is not known to Microsoft, so the assignment stays in Joy alone"
                )),
            }
        }
        users
    }

    // --- new in Planner ---------------------------------------------------

    /// Makes items of the tasks nobody knows yet. Answers the items that have a
    /// task in Planner which is not theirs for certain.
    fn tasks_without_item(&mut self, tasks: &BTreeMap<String, Task>) -> Step<BTreeSet<String>> {
        let owned: BTreeSet<&str> = self
            .links
            .values()
            .filter(|link| !link.gone)
            .map(|link| link.task.as_str())
            .collect();
        let mut free: Vec<Task> = tasks
            .values()
            .filter(|task| !owned.contains(task.id.as_str()))
            .cloned()
            .collect();
        free.sort_by(|a, b| (&a.title, &a.id).cmp(&(&b.title, &b.id)));

        let mut named = BTreeSet::new();
        let mut fresh = Vec::new();
        for part in free.chunks(BATCH) {
            self.go_on()?;
            let ids: Vec<&str> = part.iter().map(|task| task.id.as_str()).collect();
            for (task, details) in part.iter().zip(self.graph.details_of_all(&ids)?) {
                let Some(details) = details else {
                    continue;
                };
                match mark_of(&details.description) {
                    Mark::Item(id) => {
                        let done = self.named_task(&id, task, &details);
                        self.settle(&id, done)?;
                        named.insert(id);
                    }
                    Mark::Claimed(until) if until > self.host.now() => {}
                    _ => fresh.push((task.clone(), details)),
                }
            }
        }
        for (task, details) in fresh {
            self.go_on()?;
            let done = self.fresh_task(&task, details);
            self.settle(&format!("the task \"{}\"", task.title), done)?;
        }
        Ok(named)
    }

    /// Whether the item has a task in this plan.
    fn has_task(&self, id: &str) -> bool {
        self.links.get(id).is_some_and(|link| !link.gone)
    }

    /// A task that says which item it is, while this project does not know it.
    fn named_task(&mut self, id: &str, task: &Task, details: &Details) -> Step {
        let Some(item) = self.items.get(id).cloned() else {
            return Ok(());
        };
        if self.has_task(id) {
            self.note(format!(
                "{id} has more than one task in Planner; delete the one you do not need, or the \
                 Joy part of its description to make it an item of its own"
            ));
            return Ok(());
        }
        let link = self.link_for(&item, &task.id);
        let same = self.said_by_planner(&link, task, &details.description) == link.agreed;
        let now = self.host.now();
        let since = *self.state.unsure.entry(id.to_string()).or_insert(now);
        if same || now >= since + UNSURE_MS {
            return self.adopt(&item, link, task, details.clone());
        }
        self.note(format!(
            "{id} says something else than its task in Planner, and what was agreed on has not \
             arrived here through Git yet; both stay as they are until then"
        ));
        Ok(())
    }

    /// The task becomes the item's; Planner takes what the item says.
    fn adopt(&mut self, item: &Item, link: Link, task: &Task, details: Details) -> Step {
        self.give(item, &link, task, &details).map(drop)
    }

    /// A task the team made in Planner. Whoever marks it first makes the item.
    fn fresh_task(&mut self, task: &Task, details: Details) -> Step {
        let interrupted = self
            .state
            .creating
            .as_ref()
            .and_then(|id| self.items.get(id))
            .filter(|item| !self.has_task(&item.id) && item.title.trim() == task.title.trim())
            .cloned();
        if let Some(item) = interrupted {
            let link = self.link_for(&item, &task.id);
            return self.adopt(&item, link, task, details);
        }

        let own = own_description(&details.description);
        let claim = claimed_description(
            own.as_deref(),
            self.host.random(),
            self.host.now() + CLAIM_MS,
        );
        let claimed = match self.graph.update_details(&task.id, &details.etag, &claim) {
            Ok(claimed) => claimed,
            Err(Problem::Conflict | Problem::NotFound) => return Ok(()),
            Err(problem) => return Err(problem.into()),
        };
        let item = match self.create_item(task, own) {
            Ok(item) => item,
            Err(error) => {
                let back = self
                    .graph
                    .update_details(&task.id, &claimed.etag, &details.description);
                return Err(match back {
                    Err(Problem::Throttled(until)) => Halt::End(End::Paused(until)),
                    _ => of_one(error),
                });
            }
        };
        self.report.created_in_joy += 1;
        let id = item.id.clone();
        let link = self.link_for(&item, &task.id);
        self.items.insert(id.clone(), item.clone());
        self.keep(&id, link.clone())?;
        self.give(&item, &link, task, &claimed).map(drop)
    }

    fn create_item(&self, task: &Task, description: Option<String>) -> Result<Item, Error> {
        let title = match task.title.trim() {
            "" => "Untitled",
            title => title,
        };
        let assignees = self.members_assigned(task);
        let milestone = self
            .milestone_of_bucket(self.name_of_bucket(&task.bucket))
            .flatten();
        let status = status_from_percent("new", task.percent);
        let patch = Patch {
            kind: Some("task".into()),
            title: Some(title.to_string()),
            description: description.map(Some),
            status: (status != "new").then_some(status),
            priority: Some(priority_from_planner("medium", task.priority)),
            milestone: milestone.map(Some),
            assignees: (!assignees.is_empty()).then_some(assignees),
        };
        let by = self.member_of(task.created_by.as_deref());
        self.host.create_item(&patch, by.as_deref())
    }

    // --- new in Joy -------------------------------------------------------

    /// Whether the item should have a task and has none.
    fn needs_task(&self, item: &Item) -> bool {
        is_open(&item.status)
            && match self.links.get(&item.id) {
                Some(link) => link.gone && link.agreed != Values::of(item),
                None => true,
            }
    }

    fn items_without_task(&mut self, named: &BTreeSet<String>) -> Step {
        let missing: Vec<Item> = self
            .items
            .values()
            .filter(|item| self.needs_task(item) && !named.contains(&item.id))
            .cloned()
            .collect();
        for item in missing {
            self.go_on()?;
            let done = self.create_task(&item);
            if matches!(done, Err(Halt::One(_))) {
                self.state.creating = None;
            }
            self.settle(&item.id, done)?;
        }
        Ok(())
    }

    fn create_task(&mut self, item: &Item) -> Step {
        let bucket =
            self.bucket_named(&bucket_name(item.milestone.as_deref(), &self.milestones))?;
        let users = self.users_assigned(item);
        self.state.creating = Some(item.id.clone());
        self.state.save(self.host)?;
        let task = self.graph.create_task(
            &self.state.plan,
            &json!({
                "bucketId": bucket,
                "title": item.title,
                "percentComplete": percent_for(&item.status),
                "priority": planner_priority(&item.priority),
                "assignments": assignments(&users, &[]),
            }),
        )?;
        self.report.created_in_planner += 1;
        let link = self.link_for(item, &task.id);
        let mut so_far = link.clone();
        so_far.agreed.description = None;
        self.keep(&item.id, so_far)?;
        let details = self.details_of_new(&task.id)?;
        let description = description_for_planner(&item.id, &link.agreed);
        self.graph
            .update_details(&task.id, &details.etag, &description)?;
        self.keep(&item.id, link)
    }

    /// Planner makes a task's details a moment after the task.
    fn details_of_new(&self, task: &str) -> Step<Details> {
        for _ in 1..ATTEMPTS {
            match self.graph.details(task) {
                Err(Problem::NotFound) => self.host.sleep(Duration::from_secs(1)),
                other => return Ok(other?),
            }
        }
        Ok(self.graph.details(task)?)
    }
}

enum Given {
    /// Planner had everything already.
    Nothing,
    Written,
    /// Somebody changed the task in between; nothing is agreed on.
    Overtaken,
}

/// An address in the form in which Microsoft accounts are kept.
fn address(email: Option<&str>) -> Option<String> {
    let email = email?.trim();
    (!email.is_empty()).then(|| email.to_lowercase())
}
