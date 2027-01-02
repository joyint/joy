// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! One person's machine: a checkout of the project, what joy keeps for the
//! plugin, and a clock that only moves when something is waited for or asked.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use msplanner::auth::CLIENT_ID;
use msplanner::commands::{Call, PLAN as PLAN_SETTING};
use msplanner::host::*;
use msplanner::store::Link;

use crate::planner::{Planner, Task, PLAN, TENANT};

pub const CLIENT: &str = "00001111-aaaa-2222-bbbb-3333cccc4444";
const START: u64 = 1_800_000_000_000;

pub struct Machine {
    pub planner: Rc<RefCell<Planner>>,
    pub items: RefCell<BTreeMap<String, Item>>,
    pub encrypted: RefCell<BTreeMap<String, Item>>,
    pub milestones: RefCell<Vec<Milestone>>,
    pub members: Vec<Member>,
    /// Fields the project does not let the plugin change.
    pub denied: Vec<&'static str>,
    pub may_create: bool,
    /// The names given for changes: item and person.
    pub changed_by: RefCell<Vec<(String, Option<String>)>>,
    pub shared: RefCell<BTreeMap<String, String>>,
    pub local: RefCell<BTreeMap<String, String>>,
    pub secrets: RefCell<BTreeMap<(String, String), String>>,
    pub settings: RefCell<BTreeMap<String, String>>,
    pub locked_elsewhere: Cell<bool>,
    pub locks: RefCell<BTreeSet<String>>,
    pub attended: bool,
    pub cancelled: Cell<bool>,
    pub shown: RefCell<Vec<Line>>,
    /// Where a browser comes back to, with what the sign-in page says.
    pub redirect: Option<&'static str>,
    pub opens_browser: bool,
    pub opened: RefCell<Vec<String>>,
    pub offline: Cell<bool>,
    pub clock: Rc<Cell<u64>>,
    /// How long one request takes.
    pub request_ms: u64,
    pub secrets_read: Cell<usize>,
    pub writes: Cell<u64>,
}

impl Machine {
    /// Signed in, with the plan chosen. Alice and Bob have Microsoft accounts,
    /// Dave has none.
    pub fn new() -> Machine {
        let person = |name: &str| Member {
            id: format!("{name}@example.com"),
            email: Some(format!("{name}@example.com")),
        };
        let machine = Machine {
            planner: Rc::default(),
            items: RefCell::default(),
            encrypted: RefCell::default(),
            milestones: RefCell::default(),
            members: vec![person("alice"), person("bob"), person("dave")],
            denied: Vec::new(),
            may_create: true,
            changed_by: RefCell::default(),
            shared: RefCell::default(),
            local: RefCell::default(),
            secrets: RefCell::default(),
            settings: RefCell::default(),
            locked_elsewhere: Cell::new(false),
            locks: RefCell::default(),
            attended: true,
            cancelled: Cell::new(false),
            shown: RefCell::default(),
            redirect: Some("http://127.0.0.1:4711"),
            opens_browser: true,
            opened: RefCell::default(),
            offline: Cell::new(false),
            clock: Rc::new(Cell::new(START)),
            request_ms: 10,
            secrets_read: Cell::new(0),
            writes: Cell::new(0),
        };
        machine.set(PLAN_SETTING, PLAN);
        machine.set(CLIENT_ID, CLIENT);
        machine.sign_in();
        machine
    }

    /// Another person's machine with the same Planner and a copy of the project
    /// as it is now.
    pub fn colleague(&self) -> Machine {
        let other = Machine::new();
        self.planner.borrow_mut().token = "token".into();
        Machine {
            planner: self.planner.clone(),
            clock: self.clock.clone(),
            items: self.items.clone(),
            milestones: self.milestones.clone(),
            shared: self.shared.clone(),
            ..other
        }
    }

    pub fn set(&self, key: &str, value: &str) {
        self.settings.borrow_mut().insert(key.into(), value.into());
    }

    fn sign_in(&self) {
        self.planner.borrow_mut().token = "token".into();
        let far = START + 1_000 * 60 * 60 * 24 * 365;
        let mut secrets = self.secrets.borrow_mut();
        secrets.insert(
            ("login.microsoftonline.com".into(), "account".into()),
            serde_json::json!({
                "name": "alice@example.com", "tenant": TENANT, "client_id": CLIENT,
                "refresh": "r", "back": "http://127.0.0.1:4711", "approval": "granted",
            })
            .to_string(),
        );
        secrets.insert(
            ("graph.microsoft.com".into(), "access".into()),
            format!(r#"{{"token":"token","until":{far}}}"#),
        );
    }

    pub fn call(&self) -> Call<'_> {
        Call { host: self }
    }

    /// `joy msplanner sync`, as its lines of text.
    pub fn sync(&self) -> Vec<String> {
        texts(&self.call().run("sync", &[]).expect("the sync runs"))
    }

    pub fn add(&self, id: &str, title: &str, status: &str) {
        let item = Item {
            id: id.into(),
            kind: "task".into(),
            title: title.into(),
            status: status.into(),
            priority: "medium".into(),
            ..Item::default()
        };
        self.items.borrow_mut().insert(id.into(), item);
        self.touch();
    }

    /// Somebody changes an item in Joy.
    pub fn edit(&self, id: &str, change: impl FnOnce(&mut Item)) {
        change(self.items.borrow_mut().get_mut(id).unwrap());
        self.touch();
    }

    pub fn encrypt(&self, id: &str) {
        let item = self.items.borrow_mut().remove(id).unwrap();
        self.encrypted.borrow_mut().insert(id.into(), item);
        self.touch();
    }

    pub fn decrypt(&self, id: &str) {
        let item = self.encrypted.borrow_mut().remove(id).unwrap();
        self.items.borrow_mut().insert(id.into(), item);
        self.touch();
    }

    pub fn touch(&self) {
        self.writes.set(self.writes.get() + 1);
    }

    pub fn item(&self, id: &str) -> Item {
        self.items.borrow()[id].clone()
    }

    pub fn item_titled(&self, title: &str) -> Item {
        let items = self.items.borrow();
        let mut found = items.values().filter(|item| item.title == title);
        let item = found.next().unwrap_or_else(|| panic!("the item {title}"));
        assert!(found.next().is_none(), "one item {title}");
        item.clone()
    }

    pub fn milestone(&self, id: &str, title: &str) {
        self.milestones.borrow_mut().push(Milestone {
            id: id.into(),
            title: title.into(),
        });
        self.touch();
    }

    pub fn link(&self, item: &str) -> Option<Link> {
        let shared = self.shared.borrow();
        let text = shared.get(&format!("item/{item}"))?;
        Some(serde_json::from_str(text).unwrap())
    }

    pub fn task_id(&self, item: &str) -> String {
        self.link(item)
            .unwrap_or_else(|| panic!("a task for {item}"))
            .task
    }

    pub fn task(&self, item: &str) -> Task {
        self.planner.borrow().tasks[&self.task_id(item)].clone()
    }

    pub fn pass(&self, time: Duration) {
        let ms = u64::try_from(time.as_millis()).unwrap();
        self.clock.set(self.clock.get() + ms);
    }
}

pub fn texts(lines: &[Line]) -> Vec<String> {
    lines
        .iter()
        .map(|line| match line {
            Line::Text(text) => text.clone(),
            Line::Value { label, value } => format!("{label}: {value}"),
            Line::Copy { label, text } => format!("{label}:\n{text}"),
        })
        .collect()
}

impl Project for Machine {
    fn state_id(&self) -> String {
        self.writes.get().to_string()
    }

    fn items(&self) -> Result<Vec<Item>, Error> {
        Ok(self.items.borrow().values().cloned().collect())
    }

    fn encrypted_items(&self) -> Result<Vec<String>, Error> {
        Ok(self.encrypted.borrow().keys().cloned().collect())
    }

    fn milestones(&self) -> Result<Vec<Milestone>, Error> {
        Ok(self.milestones.borrow().clone())
    }

    fn members(&self) -> Result<Vec<Member>, Error> {
        Ok(self.members.clone())
    }

    fn create_item(&self, patch: &Patch, changed_by: Option<&str>) -> Result<Item, Error> {
        if !self.may_create {
            return Err(Error::Denied("no items from MS Planner here".into()));
        }
        let number = self.items.borrow().len() + 1;
        let id = format!("TP-{number:04}-{:02X}", self.random() % 256);
        let mut item = Item {
            id: id.clone(),
            status: "new".into(),
            priority: "medium".into(),
            ..Item::default()
        };
        lay(&mut item, patch, &self.denied);
        self.changed_by
            .borrow_mut()
            .push((id.clone(), changed_by.map(str::to_string)));
        self.items.borrow_mut().insert(id, item.clone());
        self.touch();
        Ok(item)
    }

    /// The change counts as the later one, as joy takes it.
    fn update_item(
        &self,
        id: &str,
        patch: &Patch,
        _base: &Patch,
        changed_by: Option<&str>,
    ) -> Result<Written, Error> {
        let before = self.item(id);
        let mut item = before.clone();
        lay(&mut item, patch, &self.denied);
        let changed = item != before;
        if changed {
            self.items.borrow_mut().insert(id.into(), item.clone());
            self.changed_by
                .borrow_mut()
                .push((id.into(), changed_by.map(str::to_string)));
            self.touch();
        }
        let asked = [
            ("status", patch.status.is_some()),
            ("assignees", patch.assignees.is_some()),
        ];
        Ok(Written {
            item,
            changed,
            denied: asked
                .iter()
                .filter(|(name, asked)| *asked && self.denied.contains(name))
                .map(|(name, _)| name.to_string())
                .collect(),
        })
    }
}

fn lay(item: &mut Item, patch: &Patch, denied: &[&str]) {
    macro_rules! take {
        ($($field:ident),*) => {
            $(if let Some(value) = &patch.$field {
                if !denied.contains(&stringify!($field)) {
                    item.$field = value.clone();
                }
            })*
        };
    }
    take!(
        kind,
        title,
        description,
        status,
        priority,
        milestone,
        assignees
    );
}

impl Network for Machine {
    fn send(&self, request: &Request) -> Result<Response, Error> {
        self.pass(Duration::from_millis(self.request_ms));
        if self.offline.get() {
            return Err(Error::Unreachable(
                "graph.microsoft.com does not answer".into(),
            ));
        }
        Ok(self.planner.borrow_mut().answer(request))
    }
}

impl Storage for Machine {
    fn data_keys(&self, scope: Scope) -> Result<Vec<String>, Error> {
        Ok(self.place(scope).borrow().keys().cloned().collect())
    }

    fn data(&self, scope: Scope, key: &str) -> Result<Option<String>, Error> {
        Ok(self.place(scope).borrow().get(key).cloned())
    }

    fn set_data(&self, scope: Scope, key: &str, value: Option<&str>) -> Result<(), Error> {
        let mut place = self.place(scope).borrow_mut();
        match value {
            Some(value) => place.insert(key.into(), value.into()),
            None => place.remove(key),
        };
        Ok(())
    }

    fn lock(&self, key: &str, _: Duration) -> bool {
        !self.locked_elsewhere.get() && self.locks.borrow_mut().insert(key.into())
    }

    fn unlock(&self, key: &str) {
        assert!(self.locks.borrow_mut().remove(key), "{key} was locked");
    }
}

impl Machine {
    fn place(&self, scope: Scope) -> &RefCell<BTreeMap<String, String>> {
        match scope {
            Scope::Shared => &self.shared,
            Scope::Local => &self.local,
        }
    }
}

impl Secrets for Machine {
    fn secret(&self, address: &str, key: &str) -> Result<Option<String>, Error> {
        self.secrets_read.set(self.secrets_read.get() + 1);
        let secrets = self.secrets.borrow();
        Ok(secrets
            .get(&(address.to_string(), key.to_string()))
            .cloned())
    }

    fn set_secret(&self, address: &str, key: &str, value: Option<&str>) -> Result<(), Error> {
        let mut secrets = self.secrets.borrow_mut();
        let name = (address.to_string(), key.to_string());
        match value {
            Some(value) => secrets.insert(name, value.into()),
            None => secrets.remove(&name),
        };
        Ok(())
    }
}

impl Settings for Machine {
    fn setting(&self, key: &str) -> Option<String> {
        self.settings.borrow().get(key).cloned()
    }
}

impl Screen for Machine {
    fn attended(&self) -> bool {
        self.attended
    }

    fn show(&self, lines: &[Line]) {
        self.shown.borrow_mut().extend_from_slice(lines);
    }

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl Browser for Machine {
    fn redirect(&self) -> Option<Redirect> {
        self.redirect.map(|address| Redirect {
            address: address.into(),
            state: format!("state-{}", self.random()),
        })
    }

    fn open(&self, url: &str) -> bool {
        self.opened.borrow_mut().push(url.into());
        self.opens_browser
    }

    fn came_back(&self, state: &str, wait: Duration) -> Option<String> {
        if self.cancelled.get() {
            return None;
        }
        let opened = self.opened.borrow();
        let query = self.planner.borrow_mut().browse(opened.last()?);
        if query.is_none() {
            self.pass(wait);
        }
        query.filter(|query| query.contains(&format!("state={state}")))
    }

    fn unguessable(&self) -> Vec<u8> {
        self.random().to_be_bytes().repeat(4)
    }
}

impl Time for Machine {
    fn now(&self) -> u64 {
        self.clock.get()
    }

    fn sleep(&self, how_long: Duration) {
        self.pass(how_long);
    }

    /// Differs with every call of every machine.
    fn random(&self) -> u64 {
        self.clock.set(self.clock.get() + 1);
        self.clock.get()
    }
}
