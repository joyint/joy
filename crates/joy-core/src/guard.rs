// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Centralized runtime validation for Joy's Trust Model.
//!
//! Guard intercepts write operations and checks them against the project's
//! member capabilities. It is the enforcement point for the Guardianship
//! pillar of AI Governance (ADR-021).
//!
//! Guard is zero-overhead for simple setups: when no members are configured,
//! or when the acting member has `capabilities: all`, checks return `Allow`
//! without capability mapping.

use std::collections::BTreeMap;
use std::path::Path;

use crate::error::JoyError;
use crate::identity::Identity;
use crate::model::item::{Capability, Item, Status};
use crate::model::project::{Member, MemberCapabilities, MemberKind, Project};
use crate::store;

/// What operation is being attempted.
#[derive(Debug, Clone)]
pub enum Action {
    CreateItem,
    /// Create a job, or make an item one: the jobs capability, as every
    /// other step of a job (JOY-0300-09). An AI member holds it for the
    /// person it acts for, as when it is given a job
    /// (`grants::job_assignee`).
    CreateJob,
    UpdateItem,
    DeleteItem,
    ChangeStatus {
        from: Status,
        to: Status,
    },
    /// Status change on a `job` item. Separate from [`Action::ChangeStatus`]
    /// because the whole job lifecycle is governed by the `jobs`
    /// capability, and the triage gate (`new -> open`) denies AI members
    /// by default -- setting a job to open lets its assignee take it and
    /// spend, and that belongs to a human unless a `job: new -> open` status
    /// rule explicitly says otherwise. See JOY-01FE-37.
    /// The job's assignee rides along (JOY-027A-AB): a job is under its
    /// assignee's control, so only the assignee moves it from open to
    /// in-progress and from in-progress to review. None: no assignee yet.
    ChangeJobStatus {
        from: Status,
        to: Status,
        assignee: Option<crate::member_ref::MemberRef>,
    },
    AssignItem,
    AddComment,
    ManageProject,
    ManageMilestone,
    CreateRelease,
    /// Write a saved board: its members decide who may (JOY-02E8-AC), the
    /// guard only asks for proof of who acts.
    ChangeBoard,
    /// Set or clear `everyone` on a saved board.
    OpenBoardToAll,
}

impl Action {
    /// The action of creating an item of `item_type`: a job needs the
    /// jobs capability, every other kind create (JOY-0300-09).
    pub fn create(item_type: &crate::model::item::ItemType) -> Action {
        if matches!(item_type, crate::model::item::ItemType::Job) {
            Action::CreateJob
        } else {
            Action::CreateItem
        }
    }

    /// Map this action to the capability required to perform it.
    /// This is the authoritative source for the action-to-capability mapping.
    pub fn required_capability(&self) -> Capability {
        match self {
            Action::CreateItem => Capability::Create,
            Action::CreateJob => Capability::Jobs,
            Action::UpdateItem => Capability::Create,
            Action::DeleteItem => Capability::Delete,
            Action::AssignItem => Capability::Assign,
            Action::AddComment => Capability::Create,
            Action::ManageProject => Capability::Manage,
            Action::ManageMilestone => Capability::Manage,
            Action::CreateRelease => Capability::Manage,
            Action::ChangeBoard => Capability::Create,
            Action::OpenBoardToAll => Capability::Manage,
            Action::ChangeStatus { to, .. } => match to {
                Status::InProgress => Capability::Implement,
                Status::Review => Capability::Review,
                Status::Closed => Capability::Review,
                Status::Deferred => Capability::Plan,
                Status::Open => Capability::Plan,
                Status::New => Capability::Create,
            },
            Action::ChangeJobStatus { .. } => Capability::Jobs,
        }
    }
}

/// Result of a guard check.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Allow,
    Deny(String),
    Warn(String),
}

impl Verdict {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Verdict::Allow | Verdict::Warn(_))
    }

    pub fn is_denied(&self) -> bool {
        matches!(self, Verdict::Deny(_))
    }

    /// Convert this verdict into a Result, logging enforcement events.
    /// Deny becomes an error; Allow and Warn succeed.
    /// `target` is the item/milestone ID or "project" for management actions.
    pub fn enforce(self, root: &Path, target: &str, identity: &Identity) -> Result<(), JoyError> {
        match self {
            Verdict::Allow => Ok(()),
            Verdict::Warn(reason) => {
                crate::event_log::log_event_as(
                    root,
                    crate::event_log::EventType::GuardWarned,
                    target,
                    Some(&reason),
                    &identity.log_user(),
                );
                eprintln!("Warning: {reason}");
                Ok(())
            }
            Verdict::Deny(reason) => {
                crate::event_log::log_event_as(
                    root,
                    crate::event_log::EventType::GuardDenied,
                    target,
                    Some(&reason),
                    &identity.log_user(),
                );
                // A machine that does not know who acts is not a member
                // being denied a right: it is a question nobody answered.
                // The typed error carries the remedy and no "guard
                // denied:" in front of it.
                if identity.member.id().trim().is_empty() {
                    return Err(JoyError::UnknownActingMember);
                }
                Err(JoyError::GuardDenied(reason))
            }
        }
    }
}

/// One-shot guard check: resolve identity from session, check, enforce.
pub fn enforce(root: &Path, action: &Action, target: &str) -> Result<(), JoyError> {
    let identity = crate::identity::resolve_identity(root).unwrap_or(Identity {
        member: "unknown".into(),
        delegated_by: None,
        authenticated: false,
        grant: None,
        job: None,
    });
    Guard::load(root)?
        .check_at(action, target, &identity)
        .enforce(root, target, &identity)
}

/// Configuration for a single transition gate.
#[derive(Debug, Clone)]
pub struct GateConfig {
    /// Whether AI members are allowed to perform this transition.
    pub allow_ai: bool,
}

/// Centralized runtime validation for the Trust Model.
pub struct Guard {
    members: BTreeMap<String, Member>,
    gates: BTreeMap<String, GateConfig>,
    /// The project as it was loaded: what an AI member may do is worked
    /// out from two signed entries in it ([`crate::auth::grants`]).
    project: Project,
    /// Where the project lies, for the rules that have to read an item
    /// to decide ([`Guard::check_at`]). None for a guard built from a
    /// project in memory.
    root: Option<std::path::PathBuf>,
}

impl Guard {
    /// Whether the project has an AI member, by the kind of its members.
    fn has_ai_members(&self) -> bool {
        self.members.values().any(|m| m.kind == MemberKind::Ai)
    }

    /// Create a Guard from a loaded project (no gates).
    pub fn new(project: &Project) -> Self {
        Self {
            members: project
                .members()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            gates: BTreeMap::new(),
            project: project.clone(),
            root: None,
        }
    }

    /// Create a Guard with gates.
    pub fn with_gates(project: &Project, gates: BTreeMap<String, GateConfig>) -> Self {
        Self {
            members: project
                .members()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            gates,
            project: project.clone(),
            root: None,
        }
    }

    /// Load project.yaml and create a Guard, including gate config.
    pub fn load(root: &Path) -> Result<Self, JoyError> {
        let project_path = store::joy_dir(root).join(store::PROJECT_FILE);
        let project = store::load_project(root)?;
        let gates = load_gates(&project_path)?;
        let mut guard = Self::with_gates(&project, gates);
        guard.root = Some(root.to_path_buf());
        Ok(guard)
    }

    /// Get the configured gates (for display in joy project).
    pub fn gates(&self) -> &BTreeMap<String, GateConfig> {
        &self.gates
    }

    /// Check whether `action` on `target` is allowed for the identity:
    /// what every host enforces with. `target` is the id of the item or
    /// milestone, or `project` for a management action.
    ///
    /// Two kinds of member are held to WHAT they write, not only to how
    /// (JI-01A7-0F): an AI member whose token is for one job writes that
    /// job and the items it names, and a platform member writes two
    /// things, a job of its own back to new and a comment on a job.
    /// Everybody else is judged by [`Guard::check`].
    pub fn check_at(&self, action: &Action, target: &str, identity: &Identity) -> Verdict {
        if self.project.kind_of(identity.member.id()) == MemberKind::Platform
            && self.project.has_member_key(identity.member.id())
        {
            return self.platform_verdict(action, target, identity);
        }
        if let Some(job) = identity.job.as_deref() {
            if let Err(reason) = self.inside_its_job(job, target) {
                return Verdict::Deny(reason);
            }
        }
        self.judge(action, identity)
    }

    /// The jobs of the project, where this guard knows where it lies.
    fn jobs(&self) -> Vec<Item> {
        self.root
            .as_deref()
            .and_then(|root| crate::items::load_jobs(root).ok())
            .unwrap_or_default()
    }

    /// Whether `target` is the job a session is for or one of the items
    /// that job names: a scope item, or an item under one (a scope entry
    /// that is a container means what it holds).
    fn inside_its_job(&self, job_id: &str, target: &str) -> Result<(), String> {
        let outside =
            || format!("this session is for job {job_id}, and {target} is not part of it");
        if target == job_id {
            return Ok(());
        }
        let jobs = self.jobs();
        let scope: Vec<&str> = jobs
            .iter()
            .find(|job| job.id == job_id)
            .and_then(|job| job.job.as_ref())
            .map(|spec| spec.scope.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let Some(root) = self.root.as_deref() else {
            return Err(outside());
        };
        // up the parents, as far as they go (bounded: a loop in the data
        // must not hang a refusal)
        let mut at = Some(target.to_string());
        for _ in 0..32 {
            let Some(id) = at else { break };
            if scope.contains(&id.as_str()) {
                return Ok(());
            }
            at = crate::items::load_item(root, &id)
                .ok()
                .and_then(|item| item.parent);
        }
        Err(outside())
    }

    /// What a platform member may write itself: one of its own jobs back
    /// to new, and a comment on a job. Its jobs are those that name it in
    /// `runs_on`; the comment is also allowed on a job that was taken
    /// back from it, where it says what it left behind.
    fn platform_verdict(&self, action: &Action, target: &str, identity: &Identity) -> Verdict {
        let name = identity.member.id();
        if !identity.authenticated {
            return Verdict::Deny(format!(
                "the platform {name} has to prove itself with its key"
            ));
        }
        let jobs = self.jobs();
        let job = jobs.iter().find(|job| job.id == target);
        let its_own = job.is_some_and(|job| crate::auth::job_token::runs_on(job) == Some(name));
        let allowed = match action {
            Action::ChangeJobStatus {
                to: Status::New, ..
            } => its_own,
            Action::AddComment => job.is_some(),
            _ => false,
        };
        if allowed {
            Verdict::Allow
        } else {
            Verdict::Deny(format!(
                "the platform {name} only sends its own jobs back to new and comments on a job"
            ))
        }
    }

    /// Check whether an action is allowed for the given identity, where
    /// no target is at hand. A member that is held to what it writes
    /// ([`Guard::check_at`]) is refused here: without a target nothing
    /// says the write is theirs to make.
    pub fn check(&self, action: &Action, identity: &Identity) -> Verdict {
        if let Some(job) = identity.job.as_deref() {
            return Verdict::Deny(format!("this session is for job {job} and nothing else"));
        }
        if self.project.kind_of(identity.member.id()) == MemberKind::Platform
            && self.project.has_member_key(identity.member.id())
        {
            return Verdict::Deny(format!(
                "the platform {} only sends its own jobs back to new and comments on a job",
                identity.member.id()
            ));
        }
        self.judge(action, identity)
    }

    /// The rules of the trust model for a member that may write
    /// anything its capabilities allow.
    fn judge(&self, action: &Action, identity: &Identity) -> Verdict {
        // No members configured: no restrictions
        if self.members.is_empty() {
            return Verdict::Allow;
        }

        // Nobody is acting: no delegation session, no git config naming a
        // member, and no forge account naming one either (operator
        // decision 2026-09-19, JOY-02AE-1A).
        // A fresh clone or a second machine with none of the three
        // arrives here, and an empty name in front of "is not a
        // registered project member" is not a sentence anybody can act
        // on. [`Verdict::enforce`] turns this one into
        // `UnknownActingMember`, whose text names the remedy.
        if identity.member.id().trim().is_empty() {
            return Verdict::Deny(JoyError::UnknownActingMember.to_string());
        }

        // Look up the member
        // By the key the project knows the member under: an AI session
        // from before the member files still names it the older way.
        let member = match self.project.member_by_key(identity.member.id()) {
            Some(m) => m,
            None => {
                return Verdict::Deny(format!(
                    "{} is not a registered project member",
                    identity.member
                ));
            }
        };

        // A job is under its assignee's control (JOY-027A-AB): starting it
        // and handing it to review are the assignee's, whoever else holds
        // the jobs capability. Changing the assignee stays a plain
        // assignment, which is how control is handed over.
        //
        // One more may start it: a person, when the assignee is an AI
        // member. An approved job is the AI member's to take from the open
        // ones; a person who sets it to in-progress themselves orders
        // exactly this job to be worked now (operator 2026-10-08). Handing
        // it to review stays the assignee's alone.
        if let Action::ChangeJobStatus { from, to, assignee } = action {
            let assignee_only = matches!(
                (from, to),
                (Status::Open, Status::InProgress) | (Status::InProgress, Status::Review)
            );
            let ordered_by_a_person = matches!((from, to), (Status::Open, Status::InProgress))
                && !self.project.is_ai(identity.member.id())
                && assignee
                    .as_ref()
                    .is_some_and(|a| self.project.is_ai(a.id()));
            if assignee_only && !ordered_by_a_person {
                match assignee {
                    Some(a) if a.id() == identity.member.id() => {}
                    Some(a) => {
                        return Verdict::Deny(format!(
                            "only the assignee {} moves a job from {} to {}; {} is not the assignee",
                            a,
                            status_str(from),
                            status_str(to),
                            identity.member
                        ));
                    }
                    None => {
                        return Verdict::Deny(format!(
                            "a job without an assignee cannot move from {} to {}",
                            status_str(from),
                            status_str(to)
                        ));
                    }
                }
            }
        }
        // AI-specific restrictions apply regardless of capabilities (even capabilities: all)
        if self.project.is_ai(&identity.member) {
            let required = action.required_capability();

            // AI members are never allowed to perform manage actions
            if required == Capability::Manage {
                return Verdict::Deny(format!(
                    "AI member {} cannot perform manage actions",
                    identity.member
                ));
            }

            // Configurable gates (e.g. allow_ai: false on review->closed)
            if let Action::ChangeStatus { from, to } = action {
                let key = format!("{} -> {}", status_str(from), status_str(to));
                if let Some(gate) = self.gates.get(&key) {
                    if !gate.allow_ai {
                        return Verdict::Deny(format!(
                            "AI member {} blocked by gate on {} (allow_ai: false)",
                            identity.member, key
                        ));
                    }
                }
            }

            // Two steps of a job are a person's, always (operator
            // 2026-10-08): approving it (new -> open), which lets its
            // assignee take it and spend, and accepting its result
            // (review -> closed). No status rule opens them to an AI
            // member. The other job steps follow `job: `-prefixed
            // status_rules keys, open to AI members unless a rule says no.
            if let Action::ChangeJobStatus { from, to, .. } = action {
                let key = format!("job: {} -> {}", status_str(from), status_str(to));
                let a_persons_step = matches!(
                    (from, to),
                    (Status::New, Status::Open) | (Status::Review, Status::Closed)
                );
                let allow_ai =
                    !a_persons_step && self.gates.get(&key).is_none_or(|gate| gate.allow_ai);
                if !allow_ai {
                    return Verdict::Deny(format!(
                        "AI member {} blocked by job gate on {} (allow_ai: false)",
                        identity.member, key
                    ));
                }
            }
        }

        // Auth enforcement (see `needs_authentication`): every action
        // needs proof once AI members exist, a manage action needs it as
        // soon as anybody has a key. A host that can ask asks for the
        // passphrase BEFORE this check (the CLI's auth gate, operator
        // 2026-09-27); this refusal is for the host that cannot.
        if self.needs_authentication(action, identity) {
            let what = if self.has_ai_members() {
                "this action"
            } else {
                "manage actions"
            };
            return Verdict::Deny(format!(
                "{} must authenticate to perform {what}. Run `joy auth`.",
                identity.member
            ));
        }

        // An AI member of a project with member files may do what two
        // people signed for it, and nothing else (JI-019D-46): the
        // project maximum and what its delegator allows. No signature,
        // no capability; no capability, no action, whichever kind.
        if self.project.is_ai(&identity.member) && crate::auth::grants::applies(&self.project) {
            let required = action.required_capability();
            // A job step is no exception: the assignee that starts its
            // own job holds the jobs capability for the person it acts
            // for, the same rule that offered it the job and decided
            // when the job was set to open (`grants::job_terms`). A
            // member changed since then is refused here.
            let delegator = identity
                .delegated_by
                .as_ref()
                .map(|d| d.id())
                .unwrap_or_default();
            return match crate::auth::grants::effective(
                &self.project,
                identity.member.id(),
                delegator,
                identity.grant.as_deref(),
            ) {
                Err(reason) => Verdict::Deny(reason),
                Ok(may) if may.allows(&required) => Verdict::Allow,
                Ok(_) => Verdict::Deny(format!(
                    "{} does not have '{}' capability",
                    identity.member, required
                )),
            };
        }

        // Fast path: capabilities: all allows everything
        if member.capabilities == MemberCapabilities::All {
            return Verdict::Allow;
        }

        let required = action.required_capability();

        // Check if the member has the required capability
        if member.has_capability(&required) {
            Verdict::Allow
        } else if required.is_management() || required == Capability::Jobs {
            // Management actions are hard-denied (not just warned), and so
            // is everything done with a job: without jobs nothing is done
            // with jobs (operator 2026-12-23, JOY-0300-09)
            Verdict::Deny(format!(
                "{} does not have '{}' capability",
                identity.member, required
            ))
        } else {
            Verdict::Warn(format!(
                "{} does not have '{}' capability. \
                 This action may be rejected by Joy Judge.",
                identity.member, required
            ))
        }
    }

    /// Whether `check` would refuse `action` for want of proof, before
    /// any capability is looked at: every action once AI members exist
    /// (an AI must never piggyback on a person's file-based session),
    /// and manage actions once anybody holds a key. A host that can ask
    /// for the passphrase asks when this is true, instead of refusing
    /// (operator, 2026-09-27).
    pub fn needs_authentication(&self, action: &Action, identity: &Identity) -> bool {
        if identity.authenticated {
            return false;
        }
        if self.has_ai_members() {
            return true;
        }
        let auth_active = self.members.values().any(|m| m.verify_key.is_some());
        auth_active && action.required_capability() == Capability::Manage
    }

    /// Check if removing a member (or stripping their manage) would leave
    /// no HUMAN with the manage capability (JOY-022D-DC).
    ///
    /// Who counts as a surviving manager:
    /// - never an AI member (Guard hard-denies AI the manage action, so a
    ///   nominal grant on an AI is never "the last manager" and revoking
    ///   it is always allowed);
    /// - never a PENDING INVITE (enrollment_verifier set, no verify_key
    ///   yet): until the invite is redeemed there is no one who can act,
    ///   so it must not stand in for the last active manager. Plain
    ///   unenrolled members (pre-auth projects, no verifier) count as
    ///   before.
    pub fn is_last_manager(&self, member_id: &str) -> bool {
        if self.project.kind_of(member_id) != MemberKind::Person {
            return false;
        }
        let is_manager = self
            .members
            .get(member_id)
            .map(|m| m.has_capability(&Capability::Manage))
            .unwrap_or(false);
        if !is_manager {
            return false;
        }
        let pending_invite = |m: &Member| m.enrollment_verifier.is_some() && m.verify_key.is_none();
        let survivors = self
            .members
            .iter()
            .filter(|(id, m)| {
                *id != member_id
                    && m.has_capability(&Capability::Manage)
                    && m.kind == MemberKind::Person
                    && !pending_invite(m)
            })
            .count();
        survivors == 0
    }
}

/// Convert Status to the string used in gate config keys.
pub fn status_str(s: &Status) -> &'static str {
    match s {
        Status::New => "new",
        Status::Open => "open",
        Status::InProgress => "in-progress",
        Status::Review => "review",
        Status::Closed => "closed",
        Status::Deferred => "deferred",
    }
}

/// Load gate config from project.yaml status_rules section.
fn load_gates(project_path: &Path) -> Result<BTreeMap<String, GateConfig>, JoyError> {
    let content = std::fs::read_to_string(project_path).map_err(|e| JoyError::ReadFile {
        path: project_path.to_path_buf(),
        source: e,
    })?;
    let doc: serde_json::Value = serde_yaml_ng::from_str(&content).map_err(JoyError::Yaml)?;

    let mut gates = BTreeMap::new();

    let Some(rules) = doc.get("status_rules") else {
        return Ok(gates);
    };
    let Some(rules_obj) = rules.as_object() else {
        return Ok(gates);
    };

    for (key, value) in rules_obj {
        let allow_ai = value
            .get("allow_ai")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        gates.insert(key.clone(), GateConfig { allow_ai });
    }

    Ok(gates)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_log_dir(dir: &Path) {
        std::fs::create_dir_all(dir.join(".joy").join("logs")).unwrap();
    }

    fn identity(member: &str) -> Identity {
        Identity {
            member: member.into(),
            delegated_by: None,
            authenticated: true,
            grant: None,
            job: None,
        }
    }

    fn unauthenticated_identity(member: &str) -> Identity {
        Identity {
            member: member.into(),
            delegated_by: None,
            authenticated: false,
            grant: None,
            job: None,
        }
    }

    fn ai_identity(member: &str, delegated_by: &str) -> Identity {
        Identity {
            member: member.into(),
            delegated_by: Some(delegated_by.into()),
            authenticated: true,
            grant: None,
            job: None,
        }
    }

    fn project_with_members(members: Vec<(&str, MemberCapabilities)>) -> Project {
        let mut project = Project::new("Test".into(), Some("TST".into()));
        for (name, caps) in members {
            // as a project file holds them: an older one may name an AI
            // member with every capability, which nobody can add today
            project.insert_as_read(
                name,
                Member::of_kind(
                    if crate::model::project::is_ai_member(name) {
                        crate::model::project::MemberKind::Ai
                    } else {
                        crate::model::project::MemberKind::Person
                    },
                    caps,
                ),
            );
        }
        project
    }

    fn specific_caps(caps: &[Capability]) -> MemberCapabilities {
        let map: BTreeMap<Capability, _> = caps.iter().map(|c| (*c, Default::default())).collect();
        MemberCapabilities::Specific(map)
    }

    /// JOY-0300-09: without the jobs capability nothing is done with a
    /// job, refused outright: creating one, releasing it, starting it,
    /// sending it back from review, any other step; any other item needs
    /// create.
    #[test]
    fn creating_a_job_needs_the_jobs_capability() {
        use crate::model::item::ItemType;
        let project = project_with_members(vec![
            ("lead@example.com", MemberCapabilities::All),
            (
                "dev@example.com",
                specific_caps(&[Capability::Create, Capability::Implement]),
            ),
            (
                "ops@example.com",
                specific_caps(&[Capability::Create, Capability::Jobs]),
            ),
        ]);
        let guard = Guard::new(&project);
        assert!(matches!(
            Action::create(&ItemType::Task),
            Action::CreateItem
        ));
        assert!(matches!(Action::create(&ItemType::Job), Action::CreateJob));
        assert_eq!(
            guard.check(
                &Action::create(&ItemType::Task),
                &identity("dev@example.com")
            ),
            Verdict::Allow
        );
        match guard.check(&Action::CreateJob, &identity("dev@example.com")) {
            Verdict::Deny(reason) => assert!(reason.contains("'jobs'"), "{reason}"),
            other => panic!("a member without jobs creates no job: {other:?}"),
        }
        assert_eq!(
            guard.check(&Action::CreateJob, &identity("ops@example.com")),
            Verdict::Allow
        );
        assert_eq!(
            guard.check(&Action::CreateJob, &identity("lead@example.com")),
            Verdict::Allow
        );
        // every step of a job, the member being its assignee or not
        for (from, to) in [
            (Status::New, Status::Open),
            (Status::Open, Status::InProgress),
            (Status::InProgress, Status::Review),
            (Status::Review, Status::InProgress),
            (Status::Review, Status::Closed),
            (Status::Open, Status::New),
            (Status::Open, Status::Deferred),
        ] {
            let step = Action::ChangeJobStatus {
                from: from.clone(),
                to: to.clone(),
                assignee: Some("dev@example.com".into()),
            };
            match guard.check(&step, &identity("dev@example.com")) {
                Verdict::Deny(reason) => assert!(reason.contains("'jobs'"), "{reason}"),
                other => panic!("{from:?} -> {to:?} without jobs: {other:?}"),
            }
            let ops = Action::ChangeJobStatus {
                from,
                to,
                assignee: Some("ops@example.com".into()),
            };
            assert!(!matches!(
                guard.check(&ops, &identity("ops@example.com")),
                Verdict::Deny(_)
            ));
        }
    }

    /// A job is under its assignee's control (JOY-027A-AB): only the
    /// assignee starts it and hands it to review; everyone with the jobs
    /// capability still opens, stops, reopens or reassigns it.
    #[test]
    fn only_the_assignee_starts_a_job_and_hands_it_to_review() {
        let project = project_with_members(vec![
            ("dev@example.com", MemberCapabilities::All),
            ("other@example.com", MemberCapabilities::All),
            ("vibe", specific_caps(&[Capability::Jobs])),
        ]);
        let guard = Guard::new(&project);
        let ai: crate::member_ref::MemberRef = "vibe".into();
        let start = Action::ChangeJobStatus {
            from: Status::Open,
            to: Status::InProgress,
            assignee: Some(ai.clone()),
        };
        // the assignee, delegated by a human: allowed
        assert_eq!(
            guard.check(&start, &ai_identity("vibe", "dev@example.com")),
            Verdict::Allow
        );
        // a person starts an AI member's job: the explicit order to work
        // exactly this one now
        assert_eq!(
            guard.check(&start, &identity("dev@example.com")),
            Verdict::Allow
        );
        let review = Action::ChangeJobStatus {
            from: Status::InProgress,
            to: Status::Review,
            assignee: Some(ai.clone()),
        };
        assert_eq!(
            guard.check(&review, &ai_identity("vibe", "dev@example.com")),
            Verdict::Allow
        );
        assert!(matches!(
            guard.check(&review, &identity("other@example.com")),
            Verdict::Deny(_)
        ));
        // a human assignee starts their own job
        let mine = Action::ChangeJobStatus {
            from: Status::Open,
            to: Status::InProgress,
            assignee: Some("dev@example.com".into()),
        };
        assert_eq!(
            guard.check(&mine, &identity("dev@example.com")),
            Verdict::Allow
        );
        assert!(matches!(
            guard.check(&mine, &identity("other@example.com")),
            Verdict::Deny(_)
        ));
        // no assignee yet: nothing to start
        let nobody = Action::ChangeJobStatus {
            from: Status::Open,
            to: Status::InProgress,
            assignee: None,
        };
        assert!(matches!(
            guard.check(&nobody, &identity("dev@example.com")),
            Verdict::Deny(_)
        ));
        // the rest of the lifecycle is not the assignee's alone: open,
        // stop, reopen
        for (from, to) in [
            (Status::New, Status::Open),
            (Status::InProgress, Status::Open),
            (Status::Closed, Status::Open),
        ] {
            let action = Action::ChangeJobStatus {
                from,
                to,
                assignee: Some(ai.clone()),
            };
            assert_eq!(
                guard.check(&action, &identity("other@example.com")),
                Verdict::Allow,
                "{action:?}"
            );
        }
    }

    /// In a project from before the member files an AI member without
    /// the capability is refused for a MANAGEMENT action and only warned
    /// for WORK, and the action runs: the validation saw exactly this.
    /// It stays that way until a person brings the project over; with
    /// member files the next case holds (JI-019D-46).
    #[test]
    fn an_ai_without_the_capability_is_refused_for_management_and_only_warned_for_work() {
        let project = project_with_members(vec![
            ("dev@example.com", MemberCapabilities::All),
            ("claude", specific_caps(&[Capability::Review])),
        ]);
        let guard = Guard::new(&project);
        let ai = ai_identity("claude", "dev@example.com");

        match guard.check(&Action::CreateItem, &ai) {
            Verdict::Deny(reason) => assert!(reason.contains("'create'"), "{reason}"),
            other => panic!("create without the capability: {other:?}"),
        }

        let start = Action::ChangeStatus {
            from: Status::Open,
            to: Status::InProgress,
        };
        match guard.check(&start, &ai) {
            Verdict::Warn(reason) => assert!(reason.contains("'implement'"), "{reason}"),
            other => panic!("start without implement: {other:?}"),
        }
    }

    /// With member files an AI member does what two people signed for
    /// it and nothing else: no capability, no action, work or not.
    #[test]
    fn with_member_files_an_ai_without_the_capability_is_refused_whatever_the_action() {
        use crate::auth::vouch::{self, Occasion};
        use crate::auth::IdentityKeypair;
        use crate::model::project::MemberLayout;

        let mut project = Project::new("Test".into(), Some("TST".into()));
        project.set_member_layout(MemberLayout::Files);
        let kp = IdentityKeypair::from_seed(&[7; 32]);
        let mut dev = Member::person(MemberCapabilities::All);
        dev.verify_key = Some(kp.public_key().to_hex());
        project.register_member("dev@example.com", dev).unwrap();
        let mut claude = Member::ai(specific_caps(&[Capability::Review]));
        vouch::sign(
            &project,
            "dev@example.com",
            &kp,
            "claude",
            &mut claude,
            Occasion::New,
        );
        project.register_member("claude", claude).unwrap();

        let guard = Guard::new(&project);
        let ai = ai_identity("claude", "dev@example.com");
        let start = Action::ChangeStatus {
            from: Status::Open,
            to: Status::InProgress,
        };
        match guard.check(&start, &ai) {
            Verdict::Deny(reason) => assert!(reason.contains("'implement'"), "{reason}"),
            other => panic!("start without implement: {other:?}"),
        }
        match guard.check(&Action::CreateItem, &ai) {
            Verdict::Deny(reason) => assert!(reason.contains("'create'"), "{reason}"),
            other => panic!("create without the capability: {other:?}"),
        }
        let close = Action::ChangeStatus {
            from: Status::Review,
            to: Status::Closed,
        };
        assert_eq!(guard.check(&close, &ai), Verdict::Allow);
        // its own job is no exception: taking a job needs the jobs
        // capability, as the rule that offers the job says
        // (`grants::job_assignee`); a member changed after the job was
        // set to open is refused when it starts
        let take = Action::ChangeJobStatus {
            from: Status::Open,
            to: Status::InProgress,
            assignee: Some("claude".into()),
        };
        match guard.check(&take, &ai) {
            Verdict::Deny(reason) => assert!(reason.contains("'jobs'"), "{reason}"),
            other => panic!("a job taken without the jobs capability: {other:?}"),
        }
    }

    #[test]
    fn no_members_allows_all() {
        let project = Project::new("Test".into(), Some("TST".into()));
        let guard = Guard::new(&project);
        let id = identity("anyone@example.com");

        assert_eq!(guard.check(&Action::CreateItem, &id), Verdict::Allow);
        assert_eq!(guard.check(&Action::ManageProject, &id), Verdict::Allow);
        assert_eq!(guard.check(&Action::DeleteItem, &id), Verdict::Allow);
    }

    #[test]
    fn member_with_all_caps() {
        let project = project_with_members(vec![("dev@example.com", MemberCapabilities::All)]);
        let guard = Guard::new(&project);
        let id = identity("dev@example.com");

        assert_eq!(guard.check(&Action::CreateItem, &id), Verdict::Allow);
        assert_eq!(guard.check(&Action::ManageProject, &id), Verdict::Allow);
        assert_eq!(guard.check(&Action::DeleteItem, &id), Verdict::Allow);
        assert_eq!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::New,
                    to: Status::InProgress
                },
                &id
            ),
            Verdict::Allow
        );
    }

    #[test]
    fn member_with_specific_caps() {
        let project = project_with_members(vec![(
            "dev@example.com",
            specific_caps(&[Capability::Implement, Capability::Create]),
        )]);
        let guard = Guard::new(&project);
        let id = identity("dev@example.com");

        // Has Create -> Allow
        assert_eq!(guard.check(&Action::CreateItem, &id), Verdict::Allow);

        // Has Implement -> ChangeStatus to InProgress = Allow
        assert_eq!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::Open,
                    to: Status::InProgress
                },
                &id
            ),
            Verdict::Allow
        );

        // Lacks Delete -> Deny (management capability)
        assert!(matches!(
            guard.check(&Action::DeleteItem, &id),
            Verdict::Deny(_)
        ));

        // Lacks Manage -> Deny (management actions are hard-denied)
        assert!(matches!(
            guard.check(&Action::ManageProject, &id),
            Verdict::Deny(_)
        ));

        // Lacks Review -> ChangeStatus to Closed = Warn
        assert!(matches!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::Review,
                    to: Status::Closed
                },
                &id
            ),
            Verdict::Warn(_)
        ));
    }

    #[test]
    fn ai_member_blocked_from_manage() {
        let project = project_with_members(vec![
            ("dev@example.com", MemberCapabilities::All),
            (
                "claude",
                specific_caps(&[
                    Capability::Implement,
                    Capability::Review,
                    Capability::Create,
                ]),
            ),
        ]);
        let guard = Guard::new(&project);
        let id = ai_identity("claude", "dev@example.com");

        // AI with Create -> CreateItem = Allow
        assert_eq!(guard.check(&Action::CreateItem, &id), Verdict::Allow);

        // AI with Implement -> ChangeStatus to InProgress = Allow
        assert_eq!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::Open,
                    to: Status::InProgress
                },
                &id
            ),
            Verdict::Allow
        );

        // AI attempting Manage -> Deny (regardless of capabilities)
        assert!(matches!(
            guard.check(&Action::ManageProject, &id),
            Verdict::Deny(_)
        ));
        assert!(matches!(
            guard.check(&Action::ManageMilestone, &id),
            Verdict::Deny(_)
        ));
        assert!(matches!(
            guard.check(&Action::CreateRelease, &id),
            Verdict::Deny(_)
        ));
    }

    /// Approving a job and accepting its result are a person's steps for
    /// good (operator 2026-10-08): no status rule opens them to an AI
    /// member, while a normal item's steps stay open to it unless a rule
    /// closes them.
    #[test]
    fn approving_and_accepting_a_job_stay_a_persons_whatever_the_rules_say() {
        let project = project_with_members(vec![
            ("dev@example.com", MemberCapabilities::All),
            (
                "claude",
                specific_caps(&[Capability::Jobs, Capability::Review, Capability::Create]),
            ),
        ]);
        let mut gates = BTreeMap::new();
        for key in ["job: new -> open", "job: review -> closed"] {
            gates.insert(key.to_string(), GateConfig { allow_ai: true });
        }
        let guard = Guard::with_gates(&project, gates);
        let ai = ai_identity("claude", "dev@example.com");
        for (from, to) in [
            (Status::New, Status::Open),
            (Status::Review, Status::Closed),
        ] {
            let job_step = Action::ChangeJobStatus {
                from: from.clone(),
                to: to.clone(),
                assignee: Some("claude".into()),
            };
            match guard.check(&job_step, &ai) {
                Verdict::Deny(reason) => assert!(reason.contains("job gate"), "{reason}"),
                other => panic!("an AI member on a person's job step: {other:?}"),
            }
            assert_eq!(
                guard.check(&job_step, &identity("dev@example.com")),
                Verdict::Allow
            );
            // the same step of a normal item: no rule, so the AI member may
            assert_ne!(
                std::mem::discriminant(&guard.check(&Action::ChangeStatus { from, to }, &ai)),
                std::mem::discriminant(&Verdict::Deny(String::new()))
            );
        }
    }

    #[test]
    fn gate_blocks_ai_on_configured_transition() {
        let project = project_with_members(vec![
            ("dev@example.com", MemberCapabilities::All),
            (
                "claude",
                specific_caps(&[
                    Capability::Implement,
                    Capability::Review,
                    Capability::Create,
                ]),
            ),
        ]);
        let mut gates = BTreeMap::new();
        gates.insert(
            "review -> closed".to_string(),
            GateConfig { allow_ai: false },
        );
        let guard = Guard::with_gates(&project, gates);
        let ai = ai_identity("claude", "dev@example.com");
        let human = identity("dev@example.com");

        // AI blocked by gate
        assert!(matches!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::Review,
                    to: Status::Closed
                },
                &ai
            ),
            Verdict::Deny(_)
        ));

        // Human not blocked
        assert_eq!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::Review,
                    to: Status::Closed
                },
                &human
            ),
            Verdict::Allow
        );

        // AI can still do other transitions
        assert_eq!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::InProgress,
                    to: Status::Review
                },
                &ai
            ),
            Verdict::Allow
        );
    }

    #[test]
    fn no_gates_allows_all_transitions() {
        let project = project_with_members(vec![(
            "claude",
            specific_caps(&[Capability::Review, Capability::Create]),
        )]);
        let guard = Guard::new(&project); // no gates
        let ai = ai_identity("claude", "dev@example.com");

        // Without gates, AI with Review can close
        assert_eq!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::Review,
                    to: Status::Closed
                },
                &ai
            ),
            Verdict::Allow
        );
    }

    #[test]
    fn ai_member_can_close_without_gate() {
        let project = project_with_members(vec![
            ("dev@example.com", MemberCapabilities::All),
            (
                "claude",
                specific_caps(&[
                    Capability::Implement,
                    Capability::Review,
                    Capability::Create,
                ]),
            ),
        ]);
        let guard = Guard::new(&project);
        let ai = ai_identity("claude", "dev@example.com");
        let human = identity("dev@example.com");

        // Without gate config, AI with Review capability CAN close items
        assert_eq!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::Review,
                    to: Status::Closed
                },
                &ai
            ),
            Verdict::Allow
        );

        // AI can submit for review
        assert_eq!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::InProgress,
                    to: Status::Review
                },
                &ai
            ),
            Verdict::Allow
        );

        // Human can close items
        assert_eq!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::Review,
                    to: Status::Closed
                },
                &human
            ),
            Verdict::Allow
        );
    }

    #[test]
    fn unknown_member_denied() {
        let project = project_with_members(vec![("dev@example.com", MemberCapabilities::All)]);
        let guard = Guard::new(&project);
        let id = identity("stranger@example.com");

        assert!(matches!(
            guard.check(&Action::CreateItem, &id),
            Verdict::Deny(_)
        ));
    }

    #[test]
    fn status_transitions_require_correct_cap() {
        let project = project_with_members(vec![(
            "dev@example.com",
            specific_caps(&[Capability::Implement, Capability::Create]),
        )]);
        let guard = Guard::new(&project);
        let id = identity("dev@example.com");

        let check_transition = |to: Status| -> Verdict {
            guard.check(
                &Action::ChangeStatus {
                    from: Status::New,
                    to,
                },
                &id,
            )
        };

        // InProgress needs Implement -> Allow
        assert_eq!(check_transition(Status::InProgress), Verdict::Allow);
        // New needs Create -> Allow
        assert_eq!(check_transition(Status::New), Verdict::Allow);
        // Review needs Review -> Warn (missing)
        assert!(matches!(check_transition(Status::Review), Verdict::Warn(_)));
        // Closed needs Review -> Warn (missing)
        assert!(matches!(check_transition(Status::Closed), Verdict::Warn(_)));
        // Open needs Plan -> Warn (missing)
        assert!(matches!(check_transition(Status::Open), Verdict::Warn(_)));
        // Deferred needs Plan -> Warn (missing)
        assert!(matches!(
            check_transition(Status::Deferred),
            Verdict::Warn(_)
        ));
    }

    /// A realistic team with lead, developer, and AI agent.
    /// Verifies the full gate enforcement across a typical workflow.
    #[test]
    fn team_workflow_gate_enforcement() {
        let project = project_with_members(vec![
            // Lead: full access
            ("lead@example.com", MemberCapabilities::All),
            // Developer: can implement, test, create, but not review or manage
            (
                "dev@example.com",
                specific_caps(&[Capability::Implement, Capability::Test, Capability::Create]),
            ),
            // AI agent: can implement, review, create
            (
                "claude",
                specific_caps(&[
                    Capability::Implement,
                    Capability::Review,
                    Capability::Create,
                ]),
            ),
        ]);
        let guard = Guard::new(&project);

        let lead = identity("lead@example.com");
        let dev = identity("dev@example.com");
        let ai = ai_identity("claude", "lead@example.com");

        // === Creating items ===
        // All three can create (all have Create)
        assert_eq!(guard.check(&Action::CreateItem, &lead), Verdict::Allow);
        assert_eq!(guard.check(&Action::CreateItem, &dev), Verdict::Allow);
        assert_eq!(guard.check(&Action::CreateItem, &ai), Verdict::Allow);

        // === Starting work (-> InProgress needs Implement) ===
        let start = Action::ChangeStatus {
            from: Status::Open,
            to: Status::InProgress,
        };
        assert_eq!(guard.check(&start, &lead), Verdict::Allow);
        assert_eq!(guard.check(&start, &dev), Verdict::Allow);
        assert_eq!(guard.check(&start, &ai), Verdict::Allow);

        // === Submitting for review (-> Review needs Review) ===
        let submit = Action::ChangeStatus {
            from: Status::InProgress,
            to: Status::Review,
        };
        assert_eq!(guard.check(&submit, &lead), Verdict::Allow);
        // Dev lacks Review -> Warn
        assert!(matches!(guard.check(&submit, &dev), Verdict::Warn(_)));
        // AI has Review -> Allow
        assert_eq!(guard.check(&submit, &ai), Verdict::Allow);

        // === Closing items (-> Closed needs Review + acceptance gate) ===
        let close = Action::ChangeStatus {
            from: Status::Review,
            to: Status::Closed,
        };
        // Lead can close (capabilities: all)
        assert_eq!(guard.check(&close, &lead), Verdict::Allow);
        // Dev lacks Review -> Warn
        assert!(matches!(guard.check(&close, &dev), Verdict::Warn(_)));
        // Without gate config, AI with Review CAN close
        assert_eq!(guard.check(&close, &ai), Verdict::Allow);

        // === Managing project ===
        // Lead can manage
        assert_eq!(guard.check(&Action::ManageProject, &lead), Verdict::Allow);
        // Dev lacks Manage -> Deny (management actions are hard-denied)
        assert!(matches!(
            guard.check(&Action::ManageProject, &dev),
            Verdict::Deny(_)
        ));
        // AI cannot manage -> Deny
        assert!(matches!(
            guard.check(&Action::ManageProject, &ai),
            Verdict::Deny(_)
        ));
    }

    #[test]
    fn required_capability_mapping_is_complete() {
        // Verify every action maps to the expected capability
        assert_eq!(Action::CreateItem.required_capability(), Capability::Create);
        assert_eq!(Action::UpdateItem.required_capability(), Capability::Create);
        assert_eq!(Action::DeleteItem.required_capability(), Capability::Delete);
        assert_eq!(Action::AssignItem.required_capability(), Capability::Assign);
        assert_eq!(Action::AddComment.required_capability(), Capability::Create);
        assert_eq!(
            Action::ManageProject.required_capability(),
            Capability::Manage
        );
        assert_eq!(
            Action::ManageMilestone.required_capability(),
            Capability::Manage
        );
        assert_eq!(
            Action::CreateRelease.required_capability(),
            Capability::Manage
        );

        // Status transitions
        let cs = |to: Status| Action::ChangeStatus {
            from: Status::New,
            to,
        };
        assert_eq!(
            cs(Status::InProgress).required_capability(),
            Capability::Implement
        );
        assert_eq!(cs(Status::Review).required_capability(), Capability::Review);
        assert_eq!(cs(Status::Closed).required_capability(), Capability::Review);
        assert_eq!(cs(Status::Deferred).required_capability(), Capability::Plan);
        assert_eq!(cs(Status::Open).required_capability(), Capability::Plan);
        assert_eq!(cs(Status::New).required_capability(), Capability::Create);
    }

    #[test]
    fn verdict_enforce_allow() {
        let dir = tempfile::tempdir().unwrap();
        setup_log_dir(dir.path());
        let id = identity("dev@example.com");
        assert!(Verdict::Allow.enforce(dir.path(), "TST-0001", &id).is_ok());
    }

    #[test]
    fn verdict_enforce_deny_logs_event() {
        let dir = tempfile::tempdir().unwrap();
        setup_log_dir(dir.path());
        let id = identity("dev@example.com");
        let result = Verdict::Deny("blocked".into()).enforce(dir.path(), "TST-0001", &id);
        assert!(result.is_err());
        // Verify event was logged
        let events = crate::event_log::read_events(dir.path(), None, None, 100).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "guard.denied");
        assert_eq!(events[0].target, "TST-0001");
        assert_eq!(events[0].details.as_deref(), Some("blocked"));
    }

    #[test]
    fn verdict_enforce_warn_logs_event() {
        let dir = tempfile::tempdir().unwrap();
        setup_log_dir(dir.path());
        let id = identity("dev@example.com");
        let result = Verdict::Warn("caution".into()).enforce(dir.path(), "TST-0001", &id);
        assert!(result.is_ok());
        // Verify event was logged
        let events = crate::event_log::read_events(dir.path(), None, None, 100).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "guard.warned");
        assert_eq!(events[0].target, "TST-0001");
        assert_eq!(events[0].details.as_deref(), Some("caution"));
    }

    #[test]
    fn is_last_manager_solo() {
        let project = project_with_members(vec![("lead@example.com", MemberCapabilities::All)]);
        let guard = Guard::new(&project);
        assert!(guard.is_last_manager("lead@example.com"));
    }

    #[test]
    fn is_last_manager_with_backup() {
        let project = project_with_members(vec![
            ("lead@example.com", MemberCapabilities::All),
            ("backup@example.com", MemberCapabilities::All),
        ]);
        let guard = Guard::new(&project);
        assert!(!guard.is_last_manager("lead@example.com"));
        assert!(!guard.is_last_manager("backup@example.com"));
    }

    #[test]
    fn is_last_manager_pending_invite_does_not_stand_in() {
        // JOY-022D-DC: an invited-but-unredeemed manager (verifier set, no
        // key) cannot act yet — the last ACTIVE manager must stay.
        let mut project = project_with_members(vec![
            ("lead@example.com", MemberCapabilities::All),
            ("invitee@example.com", MemberCapabilities::All),
        ]);
        {
            let m = project.member_by_key_mut("invitee@example.com").unwrap();
            m.enrollment_verifier = Some("otp-verifier".into());
        }
        let guard = Guard::new(&project);
        assert!(guard.is_last_manager("lead@example.com"));
        // removing the pending INVITE itself stays fine: lead survives
        assert!(!guard.is_last_manager("invitee@example.com"));
    }

    #[test]
    fn is_last_manager_redeemed_invite_counts_again() {
        let mut project = project_with_members(vec![
            ("lead@example.com", MemberCapabilities::All),
            ("invitee@example.com", MemberCapabilities::All),
        ]);
        {
            let m = project.member_by_key_mut("invitee@example.com").unwrap();
            m.enrollment_verifier = Some("otp-verifier".into());
            m.verify_key = Some("aa".into());
        }
        let guard = Guard::new(&project);
        assert!(!guard.is_last_manager("lead@example.com"));
    }

    #[test]
    fn is_last_manager_ai_not_counted() {
        let project = project_with_members(vec![
            ("lead@example.com", MemberCapabilities::All),
            ("claude", MemberCapabilities::All),
        ]);
        let guard = Guard::new(&project);
        // AI members don't count as managers (Guard blocks AI from manage)
        assert!(guard.is_last_manager("lead@example.com"));
    }

    #[test]
    fn is_last_manager_false_for_ai_target() {
        // Revoking an AI member's nominal manage grant is never "removing the
        // last manager": the human manager still stands (JI-0161-C2).
        let project = project_with_members(vec![
            ("lead@example.com", MemberCapabilities::All),
            ("vibe", MemberCapabilities::All),
        ]);
        let guard = Guard::new(&project);
        assert!(!guard.is_last_manager("vibe"));
    }

    #[test]
    fn is_last_manager_non_manager_member() {
        let project = project_with_members(vec![
            ("lead@example.com", MemberCapabilities::All),
            (
                "dev@example.com",
                specific_caps(&[Capability::Implement, Capability::Create]),
            ),
        ]);
        let guard = Guard::new(&project);
        // lead is the only manager
        assert!(guard.is_last_manager("lead@example.com"));
        // dev is not a manager
        assert!(!guard.is_last_manager("dev@example.com"));
    }

    #[test]
    fn unauthenticated_denied_when_ai_members_exist() {
        let project = project_with_members(vec![
            ("dev@example.com", MemberCapabilities::All),
            (
                "claude",
                specific_caps(&[Capability::Implement, Capability::Create]),
            ),
        ]);
        let guard = Guard::new(&project);
        let unauth = unauthenticated_identity("dev@example.com");

        // All write actions denied for unauthenticated members
        assert!(matches!(
            guard.check(&Action::CreateItem, &unauth),
            Verdict::Deny(_)
        ));
        assert!(matches!(
            guard.check(&Action::AddComment, &unauth),
            Verdict::Deny(_)
        ));
        assert!(matches!(
            guard.check(
                &Action::ChangeStatus {
                    from: Status::Open,
                    to: Status::InProgress
                },
                &unauth
            ),
            Verdict::Deny(_)
        ));

        // Authenticated member is allowed
        let auth = identity("dev@example.com");
        assert_eq!(guard.check(&Action::CreateItem, &auth), Verdict::Allow);
    }

    #[test]
    fn unauthenticated_allowed_without_ai_members() {
        let project = project_with_members(vec![("dev@example.com", MemberCapabilities::All)]);
        let guard = Guard::new(&project);
        let unauth = unauthenticated_identity("dev@example.com");

        // No AI members -> unauthenticated access allowed (frictionless solo)
        assert_eq!(guard.check(&Action::CreateItem, &unauth), Verdict::Allow);
        assert_eq!(guard.check(&Action::AddComment, &unauth), Verdict::Allow);
    }

    #[test]
    fn verdict_helpers() {
        assert!(Verdict::Allow.is_allowed());
        assert!(!Verdict::Allow.is_denied());

        assert!(Verdict::Warn("w".into()).is_allowed());
        assert!(!Verdict::Warn("w".into()).is_denied());

        assert!(!Verdict::Deny("d".into()).is_allowed());
        assert!(Verdict::Deny("d".into()).is_denied());
    }
}
