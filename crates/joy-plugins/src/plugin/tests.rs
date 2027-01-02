// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::time::Instant;

use super::*;
use crate::local::{zone, Files, Holder, Keychain};
use crate::net::Policy;
use crate::rights::none;
use crate::services::{Presence, Redirect, Ui};

const SHORT: Duration = Duration::from_millis(200);

/// Somebody who never answers; says so when asked.
struct Silent(Mutex<Sender<()>>);

impl Ui for Silent {
    fn show(&self, _: &str) {}
    fn ask(&self, _: &str, _: bool) -> Option<String> {
        self.0.lock().unwrap().send(()).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        None
    }
    fn open_url(&self, _: &str) -> bool {
        false
    }
    fn open_redirect(&self) -> Option<Redirect> {
        None
    }
    fn await_redirect(&self, _: &str, _: Duration) -> Option<String> {
        None
    }
    fn cancelled(&self) -> bool {
        false
    }
}

fn run_short(command: &'static str) -> (Result<(), Ended>, bool) {
    let home = tempfile::tempdir().unwrap();
    for name in [
        "HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
    ] {
        std::env::set_var(name, home.path());
    }
    std::env::set_var("LOCALAPPDATA", home.path());
    std::env::set_var("APPDATA", home.path());
    std::env::set_var("USERPROFILE", home.path());
    let programs = home.path().join("programs");
    std::fs::create_dir(&programs).unwrap();
    std::env::set_var("PATH", &programs);
    let plugin = Plugin::load(joy_test_plugin::EXAMPLE).unwrap();
    let (asked, was_asked) = channel();
    let files = Arc::new(Files::new("example", None).unwrap());
    let scope = Scope {
        rights: none(),
        caller: Caller {
            member: None,
            account: None,
            presence: Presence::Person,
        },
        remotes: Vec::new(),
        env: Vec::new(),
        services: Services {
            zone: zone(),
            config: files.clone(),
            storage: files,
            secrets: Arc::new(
                Keychain::new("example", &Holder::Maker("example".into()), None).unwrap(),
            ),
            ui: Arc::new(Silent(Mutex::new(asked))),
            exec: None,
            project: None,
        },
        network: Arc::new(Network::new(Policy::default())),
    };
    let grant = plugin.grant(&scope, &[]);
    let started = Instant::now();
    let answer = call(
        runtime().unwrap(),
        &plugin.module,
        grant,
        SHORT,
        move |s, i| {
            Box::pin(async move {
                let plugin = bindings::plugin::Plugin::new(&mut *s, &i)?;
                let answer = plugin.joy_plugin_plugin().call_run(s, command, &[]).await?;
                drop(answer);
                Ok(())
            })
        },
    );
    assert!(started.elapsed() < SHORT * 5, "{:?}", started.elapsed());
    (answer, was_asked.try_recv().is_ok())
}

#[test]
fn a_plugin_that_never_rests_is_stopped() {
    let (answer, _) = run_short("spin");
    assert!(matches!(answer, Err(Ended::Late)), "{answer:?}");
}

#[test]
fn a_plugin_that_waits_for_joy_is_stopped() {
    let (answer, asked) = run_short("ask");
    assert!(matches!(answer, Err(Ended::Late)), "{answer:?}");
    assert!(asked);
}

/// The fields of every event, as text.
#[derive(Clone, Default)]
struct Said(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for Said {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut text = String::new();
        event.record(
            &mut |_: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                text.push_str(&format!("{value:?} "));
            },
        );
        self.0.lock().unwrap().push(text);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn a_call_on_the_windows_thread_is_warned_about() {
    let home = tempfile::tempdir().unwrap();
    for name in ["HOME", "XDG_CACHE_HOME", "LOCALAPPDATA"] {
        std::env::set_var(name, home.path());
    }
    let plugin = Plugin::load(joy_test_plugin::EXAMPLE).unwrap();
    joy_core::host::mark_window_thread();
    let said = Said::default();
    tracing::subscriber::with_default(said.clone(), || {
        plugin.handles(None, "https://git.example.com/acme/api.git");
    });
    let said = said.0.lock().unwrap();
    let warned = |line: &String| line.contains("window's thread") && line.contains("plugin call");
    assert!(said.iter().any(warned), "{said:?}");
}

fn field(key: &str, scope: FieldScope, per_server: bool) -> Field {
    Field {
        key: key.into(),
        label: key.into(),
        kind: "text".into(),
        scope,
        personal: false,
        per_server,
        required: false,
        secret: false,
        default_value: None,
        built_in: Vec::new(),
    }
}

#[test]
fn only_a_global_setting_can_be_declared_per_server() {
    let fields = [
        field("view", FieldScope::Project, false),
        field("client-id", FieldScope::Global, true),
    ];
    assert!(per_server_for_a_project(&fields).is_none());
    let wrong = [field("plan", FieldScope::Project, true)];
    assert_eq!(per_server_for_a_project(&wrong).unwrap().key, "plan");
}
