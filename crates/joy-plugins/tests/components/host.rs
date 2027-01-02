// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A host as a case needs it: files in a temporary home, a project in memory
//! and a web server on this machine.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use joy_core::plugins::project::*;
use joy_core::plugins::remote::Asking;
use joy_core::plugins::Error;
use joy_plugins::local::{zone, Files, Holder, Keychain, Programs};
use joy_plugins::services::{Caller, Nobody, Presence, Services};
use joy_plugins::{Hosting, Network, Plugin, Policy, Scope};

pub struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    /// From here on this process lives in an empty home.
    pub fn new() -> Home {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("HOME", dir.path());
        std::env::set_var("USERPROFILE", dir.path());
        for (name, place) in [
            ("XDG_STATE_HOME", "state"),
            ("XDG_CACHE_HOME", "cache"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_DATA_HOME", "data"),
            ("LOCALAPPDATA", "local"),
            ("APPDATA", "roaming"),
        ] {
            std::env::set_var(name, dir.path().join(place));
        }
        for name in ["http_proxy", "https_proxy", "all_proxy"] {
            std::env::remove_var(name);
            std::env::remove_var(name.to_uppercase());
        }
        let programs = dir.path().join("programs");
        std::fs::create_dir(&programs).unwrap();
        std::env::set_var("PATH", &programs);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        for level in [git2::ConfigLevel::ProgramData, git2::ConfigLevel::System] {
            // SAFETY: one process per case, and nothing has read git config yet.
            unsafe { git2::opts::set_search_path(level, "") }.unwrap();
        }
        Home { dir }
    }

    pub fn path(&self) -> &std::path::Path {
        self.dir.path()
    }
}

pub fn example() -> Arc<Plugin> {
    Arc::new(Plugin::load(joy_test_plugin::EXAMPLE).unwrap())
}

/// What the person allowed: everything the example asks for.
pub fn scope(plugin: &Arc<Plugin>) -> Scope {
    Scope {
        rights: plugin.manifest().rights.clone(),
        caller: Caller {
            member: Some("anna@example.com".into()),
            account: None,
            presence: Presence::Person,
        },
        remotes: Vec::new(),
        env: vec![
            ("EXAMPLE_TOKEN".into(), "abc".into()),
            ("OTHER".into(), "hidden".into()),
        ],
        services: Services {
            zone: zone(),
            config: Arc::new(Files::of(plugin, None).unwrap()),
            storage: Arc::new(Files::new("example", None).unwrap()),
            secrets: Arc::new(
                Keychain::new("example", &Holder::Maker("example".into()), None).unwrap(),
            ),
            ui: Arc::new(Nobody),
            exec: Some(Arc::new(Programs)),
            project: Some(Arc::new(Project::default())),
        },
        network: Arc::new(Network::new(Policy::default())),
    }
}

/// The text a command answered.
pub fn run(
    plugin: &Plugin,
    scope: &Scope,
    command: &str,
    args: &[(&str, &str)],
) -> Result<String, Error> {
    let args: Vec<(String, String)> = args
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    let tree = plugin.run(scope, command, &args)?;
    let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
    Ok(tree["text"].as_str().unwrap().to_string())
}

#[derive(Default)]
pub struct Project {
    items: Mutex<Vec<Item>>,
}

impl ProjectAccess for Project {
    fn state_id(&self) -> String {
        self.items.lock().unwrap().len().to_string()
    }

    fn items(&self) -> Result<Vec<Item>, Error> {
        Ok(self.items.lock().unwrap().clone())
    }

    fn encrypted_items(&self) -> Result<Vec<String>, Error> {
        Ok(vec!["X-9".into()])
    }

    fn create_item(&self, patch: Patch, _: Option<&str>) -> Result<Item, Error> {
        let mut items = self.items.lock().unwrap();
        let item = Item {
            id: format!("X-{}", items.len() + 1),
            kind: patch.kind.unwrap(),
            title: patch.title.unwrap(),
            ..Item::default()
        };
        items.push(item.clone());
        Ok(item)
    }

    fn update_item(
        &self,
        _: &str,
        _: Patch,
        _: Option<Patch>,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<Written, Error> {
        Err(Error::Unavailable("not here".into()))
    }

    fn comments(&self, _: &str) -> Result<Vec<Comment>, Error> {
        Ok(Vec::new())
    }

    fn add_comment(&self, _: &str, text: &str, _: Option<&str>) -> Result<Comment, Error> {
        Ok(Comment {
            text: text.to_string(),
            ..Comment::default()
        })
    }

    fn status_changes(&self, _: &str) -> Result<Vec<StatusChange>, Error> {
        Ok(Vec::new())
    }

    fn milestones(&self) -> Result<Vec<Milestone>, Error> {
        Ok(Vec::new())
    }

    fn create_milestone(&self, _: &str) -> Result<String, Error> {
        Err(Error::Unavailable("not here".into()))
    }

    fn members(&self) -> Result<Vec<Member>, Error> {
        Ok(Vec::new())
    }
}

/// A host with the example plugin; `scope` is what was allowed already.
pub struct Example {
    pub plugin: Arc<Plugin>,
    pub scope: Option<Scope>,
}

impl Hosting for Example {
    fn plugins(&self) -> Vec<Arc<Plugin>> {
        vec![self.plugin.clone()]
    }

    fn allowed(&self, _: &Plugin, _: &Asking) -> Option<Scope> {
        self.scope.clone()
    }

    fn scope(&self, _: &Plugin, _: &Asking) -> Result<Scope, Error> {
        self.scope
            .clone()
            .ok_or_else(|| Error::NotAllowed("not allowed yet".into()))
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub line: String,
    pub headers: String,
    pub body: String,
}

/// Answers every request with what `answer` makes of it: a status line, headers
/// and a body.
pub struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    pub fn new(
        answer: impl Fn(&str) -> (&'static str, String, String) + Send + Sync + 'static,
    ) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, answer) = (seen.clone(), Arc::new(answer));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, answer) = (log.clone(), answer.clone());
                std::thread::spawn(move || serve(stream, &log, answer.as_ref()));
            }
        });
        Server { port, seen }
    }

    pub fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn seen(&self) -> Vec<Request> {
        self.seen.lock().unwrap().clone()
    }
}

fn serve(
    mut stream: TcpStream,
    log: &Mutex<Vec<Request>>,
    answer: &dyn Fn(&str) -> (&'static str, String, String),
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut headers = String::new();
    loop {
        let before = headers.len();
        reader.read_line(&mut headers).unwrap();
        if headers[before..].trim().is_empty() {
            break;
        }
    }
    let body = body(&mut reader, &headers.to_lowercase());
    let path = line.split(' ').nth(1).unwrap_or_default().to_string();
    log.lock().unwrap().push(Request {
        line: line.trim().to_string(),
        headers,
        body,
    });
    let (status, more, text) = answer(&path);
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
}

fn body(reader: &mut impl BufRead, headers: &str) -> String {
    let length = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    String::from_utf8(body).unwrap()
}
