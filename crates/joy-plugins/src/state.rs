// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What one call of a plugin holds, and joy's answers to what it asks.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full};
use joy_core::plugins::project::ProjectAccess;
use joy_core::plugins::Error;
use wasmtime::component::ResourceTable;
use wasmtime_wasi::p2::pipe::MemoryOutputPipe;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_http::{
    Error as HttpError, RequestOptions, WasiBody, WasiHttpCtx, WasiHttpCtxView, WasiHttpHooks,
    WasiHttpView,
};

use crate::bindings::offered::joy;
use crate::bindings::offered::joy::types::types::Error as WitError;
use crate::net::{Network, SendError, Times};
use crate::rights::{fill_command, ItemRights, Reach};
use crate::servers::is_loopback;
use crate::services::{Caller, Presence, Redirect, Server, Services};

/// What a plugin may print for its author before the rest is dropped.
const LARGEST_LOG: usize = 64 * 1024;

/// The memory one call of a plugin gets, in all its parts together.
pub(crate) const LARGEST_MEMORY: usize = 256 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Memory {
    used: usize,
    exceeded: bool,
}

impl Memory {
    fn grow(&mut self, bytes: usize) -> wasmtime::Result<bool> {
        let used = self.used.saturating_add(bytes);
        if used > LARGEST_MEMORY {
            self.exceeded = true;
            return Err(wasmtime::Error::msg("the plugin's memory is used up"));
        }
        self.used = used;
        Ok(true)
    }
}

impl wasmtime::ResourceLimiter for Memory {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.grow(desired.saturating_sub(current))
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let entry = 2 * std::mem::size_of::<usize>();
        self.grow(desired.saturating_sub(current).saturating_mul(entry))
    }
}

/// What a call is granted: everything a plugin may ask joy for.
pub(crate) struct Grant {
    pub caller: Caller,
    pub remotes: Vec<String>,
    pub items: ItemRights,
    pub commands: Vec<String>,
    pub env: Vec<(String, String)>,
    pub reach: Reach,
    /// `None` for a call without any rights.
    pub services: Option<Services>,
    pub network: Option<Arc<Network>>,
}

impl Grant {
    pub fn nothing() -> Grant {
        Grant {
            caller: Caller {
                member: None,
                account: None,
                presence: Presence::Background,
            },
            remotes: Vec::new(),
            items: ItemRights::empty(),
            commands: Vec::new(),
            env: Vec::new(),
            reach: Reach::default(),
            services: None,
            network: None,
        }
    }
}

pub(crate) struct State {
    table: ResourceTable,
    wasi: WasiCtx,
    http: WasiHttpCtx,
    requests: Requests,
    log: MemoryOutputPipe,
    grant: Grant,
    until: Instant,
    locks: HashMap<(u8, String), Box<dyn Send + Sync>>,
    memory: Memory,
}

impl State {
    pub fn new(grant: Grant, limit: Duration) -> State {
        let log = MemoryOutputPipe::new(LARGEST_LOG);
        let until = Instant::now() + limit;
        State {
            table: ResourceTable::new(),
            wasi: WasiCtx::builder()
                .envs(&grant.env)
                .stderr(log.clone())
                .allow_tcp(false)
                .allow_udp(false)
                .build(),
            http: WasiHttpCtx::new(),
            requests: Requests {
                reach: grant.reach.clone(),
                network: grant.network.clone(),
                until,
            },
            log,
            grant,
            until,
            locks: HashMap::new(),
            memory: Memory::default(),
        }
    }

    /// What the plugin wrote for its author, a panic above all.
    pub fn log(&self) -> String {
        String::from_utf8_lossy(&self.log.contents()).into_owned()
    }

    pub fn memory(&mut self) -> &mut Memory {
        &mut self.memory
    }

    pub fn memory_exceeded(&self) -> bool {
        self.memory.exceeded
    }

    fn left(&self) -> Duration {
        self.until.saturating_duration_since(Instant::now())
    }

    fn services(&self) -> Result<Services, Error> {
        self.grant
            .services
            .clone()
            .ok_or_else(|| Error::Denied("the plugin has no rights in this call".into()))
    }

    /// Runs `work` beside the plugin, so that the call's time limit holds while
    /// it waits.
    fn serve<T: Send + 'static>(
        &self,
        work: impl FnOnce(Services) -> Result<T, Error> + Send + 'static,
    ) -> impl Future<Output = Result<T, WitError>> + Send {
        let services = self.services();
        async move {
            let services = services?;
            let answer = tokio::task::spawn_blocking(move || work(services)).await;
            Ok(answer.map_err(|_| Error::Failed("joy failed to answer the plugin".into()))??)
        }
    }

    fn with_project<T: Send + 'static>(
        &self,
        right: ItemRights,
        work: impl FnOnce(&dyn ProjectAccess) -> Result<T, Error> + Send + 'static,
    ) -> impl Future<Output = Result<T, WitError>> + Send {
        let allowed = self.grant.items.contains(right);
        self.serve(move |services| {
            if !allowed {
                return Err(Error::Denied(
                    "the plugin may not do this with items".into(),
                ));
            }
            let project = services
                .project
                .ok_or_else(|| Error::Unavailable("no project is open".into()))?;
            work(project.as_ref())
        })
    }
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl WasiHttpView for State {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            hooks: &mut self.requests,
            table: &mut self.table,
            ctx: &mut self.http,
        }
    }
}

struct Requests {
    reach: Reach,
    network: Option<Arc<Network>>,
    until: Instant,
}

type Sent = Result<
    (
        http::Response<WasiBody>,
        Box<dyn Future<Output = Result<(), HttpError>> + Send>,
    ),
    HttpError,
>;

impl WasiHttpHooks for Requests {
    fn send_request(
        &mut self,
        request: http::Request<WasiBody>,
        options: Option<RequestOptions>,
        _: Box<dyn Future<Output = Result<(), HttpError>> + Send>,
    ) -> Box<dyn Future<Output = Sent> + Send> {
        let uri = request.uri();
        let secure = uri.scheme() == Some(&http::uri::Scheme::HTTPS);
        let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });
        let allowed = uri
            .host()
            .is_some_and(|host| self.reach.allows(secure, host, port));
        let network = self.network.clone().filter(|_| allowed);
        let open = !secure && !uri.host().is_some_and(is_loopback);
        let times = Times {
            until: self.until,
            connect: options.as_ref().and_then(|o| o.connect_timeout),
            first_byte: options.as_ref().and_then(|o| o.first_byte_timeout),
            between_bytes: options.as_ref().and_then(|o| o.between_bytes_timeout),
        };
        Box::new(async move {
            let network = network.ok_or(HttpError::HttpRequestDenied)?;
            if open {
                return Err(HttpError::TlsProtocolError);
            }
            let (head, body) = request.into_parts();
            let body = body.collect().await?.to_bytes().to_vec();
            let request = http::Request::from_parts(head, body);
            let answer = tokio::task::spawn_blocking(move || network.send(request, times))
                .await
                .map_err(|e| HttpError::InternalError(Some(e.to_string())))?
                .map_err(http_error)?;
            let body = answer.map(|body| {
                Full::new(bytes::Bytes::from(body))
                    .map_err(HttpError::from)
                    .boxed_unsync()
            });
            let done: Box<dyn Future<Output = Result<(), HttpError>> + Send> =
                Box::new(async { Ok(()) });
            Ok((body, done))
        })
    }
}

fn http_error(error: SendError) -> HttpError {
    match error {
        SendError::NotAllowed => HttpError::HttpRequestDenied,
        SendError::UnknownName => HttpError::DestinationNotFound,
        SendError::Refused => HttpError::ConnectionRefused,
        SendError::Timeout => HttpError::ConnectionTimeout,
        SendError::TooLarge => HttpError::HttpResponseBodySize(None),
        SendError::Other(text) => HttpError::InternalError(Some(text)),
    }
}

impl From<Error> for WitError {
    fn from(error: Error) -> WitError {
        match error {
            Error::NotAllowed(text) | Error::Denied(text) => WitError::Denied(text),
            Error::NeedsSignIn(text) => WitError::NeedsSignIn(text),
            Error::Unreachable(text) => WitError::Unreachable(text),
            Error::TooManyRequests(text) => WitError::TooManyRequests(text),
            Error::NotFound(text) => WitError::NotFound(text),
            Error::Conflict(text) => WitError::Conflict(text),
            Error::Unavailable(text) => WitError::Unavailable(text),
            Error::Invalid(text) => WitError::Invalid(text),
            Error::Failed(text) => WitError::Failed(text),
        }
    }
}

impl From<WitError> for Error {
    fn from(error: WitError) -> Error {
        match error {
            WitError::Denied(text) => Error::Denied(text),
            WitError::NeedsSignIn(text) => Error::NeedsSignIn(text),
            WitError::Unreachable(text) => Error::Unreachable(text),
            WitError::TooManyRequests(text) => Error::TooManyRequests(text),
            WitError::NotFound(text) => Error::NotFound(text),
            WitError::Conflict(text) => Error::Conflict(text),
            WitError::Unavailable(text) => Error::Unavailable(text),
            WitError::Invalid(text) => Error::Invalid(text),
            WitError::Failed(text) => Error::Failed(text),
        }
    }
}

impl joy::types::types::Host for State {}

impl joy::context::context::Host for State {
    async fn current(&mut self) -> Caller {
        self.grant.caller.clone()
    }

    async fn utc_offset(&mut self, at: i64) -> i32 {
        self.services().map_or(0, |services| (services.zone)(at))
    }

    async fn remotes(&mut self) -> Vec<String> {
        self.grant.remotes.clone()
    }
}

impl joy::config::config::Host for State {
    async fn get(&mut self, key: String) -> Option<String> {
        self.serve(move |s| Ok(s.config.get(&key)))
            .await
            .ok()
            .flatten()
    }

    async fn servers(&mut self) -> Vec<Server> {
        self.serve(|s| Ok(s.config.servers()))
            .await
            .unwrap_or_default()
    }
}

mod storage {
    use super::*;
    use joy::storage::storage::{Host, Scope};

    impl Host for State {
        async fn keys(&mut self, scope: Scope) -> Result<Vec<String>, WitError> {
            self.serve(move |s| s.storage.keys(scope)).await
        }

        async fn get(&mut self, scope: Scope, key: String) -> Result<Option<String>, WitError> {
            self.serve(move |s| s.storage.get(scope, &key)).await
        }

        async fn set(
            &mut self,
            scope: Scope,
            key: String,
            value: Option<String>,
        ) -> Result<(), WitError> {
            self.serve(move |s| s.storage.set(scope, &key, value.as_deref()))
                .await
        }

        async fn lock(&mut self, scope: Scope, key: String, wait_ms: u32) -> bool {
            let held = (scope as u8, key.clone());
            if self.locks.contains_key(&held) {
                return true;
            }
            let wait = Duration::from_millis(wait_ms.into()).min(self.left());
            let lock = self
                .serve(move |s| Ok(s.storage.lock(scope, &key, wait)))
                .await;
            match lock.ok().flatten() {
                Some(lock) => {
                    self.locks.insert(held, lock);
                    true
                }
                None => false,
            }
        }

        async fn unlock(&mut self, scope: Scope, key: String) {
            self.locks.remove(&(scope as u8, key));
        }
    }
}

mod secrets {
    use super::*;
    use joy::secrets::secrets::{Host, Scope};

    impl Host for State {
        async fn get(
            &mut self,
            scope: Scope,
            address: String,
            key: String,
        ) -> Result<Option<String>, WitError> {
            self.serve(move |s| s.secrets.get(scope, &address, &key))
                .await
        }

        async fn set(
            &mut self,
            scope: Scope,
            address: String,
            key: String,
            value: Option<String>,
        ) -> Result<(), WitError> {
            if scope == Scope::Server {
                return Err(
                    Error::Denied("only whoever runs the platform sets this".into()).into(),
                );
            }
            self.serve(move |s| s.secrets.set(scope, &address, &key, value.as_deref()))
                .await
        }
    }
}

impl joy::ui::ui::Host for State {
    async fn show(&mut self, nodes: String) {
        let _ = self
            .serve(move |s| {
                s.ui.show(&nodes);
                Ok(())
            })
            .await;
    }

    async fn ask(&mut self, prompt: String, secret: bool) -> Option<String> {
        self.serve(move |s| Ok(s.ui.ask(&prompt, secret)))
            .await
            .ok()
            .flatten()
    }

    async fn open_url(&mut self, url: String) -> bool {
        let web = url.starts_with("https://") || url.starts_with("http://");
        web && self
            .serve(move |s| Ok(s.ui.open_url(&url)))
            .await
            .unwrap_or(false)
    }

    async fn open_redirect(&mut self) -> Option<Redirect> {
        self.serve(|s| Ok(s.ui.open_redirect()))
            .await
            .ok()
            .flatten()
    }

    async fn await_redirect(&mut self, state: String, timeout_s: u32) -> Option<String> {
        let wait = Duration::from_secs(timeout_s.into()).min(self.left());
        self.serve(move |s| Ok(s.ui.await_redirect(&state, wait)))
            .await
            .ok()
            .flatten()
    }

    async fn cancelled(&mut self) -> bool {
        self.serve(|s| Ok(s.ui.cancelled())).await.unwrap_or(false)
    }
}

impl joy::exec::exec::Host for State {
    async fn run(
        &mut self,
        command: String,
        values: Vec<(String, String)>,
        stdin: Option<String>,
    ) -> Result<String, WitError> {
        let within = self.left();
        let filled = match self.services()?.exec {
            Some(_) => fill_command(&self.grant.commands, &command, &values)?,
            None => return Err(Error::Unavailable("other programs do not run here".into()).into()),
        };
        self.serve(move |s| match s.exec {
            Some(exec) => exec.run(&filled, stdin.as_deref(), within),
            None => Err(Error::Unavailable("other programs do not run here".into())),
        })
        .await
    }
}

mod project {
    use super::*;
    use joy::project::project as wit;
    use joy_core::plugins::project as core;

    impl wit::Host for State {
        async fn state_id(&mut self) -> String {
            self.with_project(ItemRights::READ, |p| Ok(p.state_id()))
                .await
                .unwrap_or_default()
        }

        async fn items(&mut self) -> Result<Vec<wit::Item>, WitError> {
            self.with_project(ItemRights::READ, |p| Ok(all(p.items()?)))
                .await
        }

        async fn encrypted_items(&mut self) -> Result<Vec<String>, WitError> {
            self.with_project(ItemRights::READ, |p| p.encrypted_items())
                .await
        }

        async fn create_item(
            &mut self,
            patch: wit::Patch,
            changed_by: Option<String>,
        ) -> Result<wit::Item, WitError> {
            self.with_project(ItemRights::CREATE, move |p| {
                Ok(p.create_item(patch.into(), changed_by.as_deref())?.into())
            })
            .await
        }

        async fn update_item(
            &mut self,
            id: String,
            patch: wit::Patch,
            base: Option<wit::Patch>,
            changed_at: Option<String>,
            changed_by: Option<String>,
        ) -> Result<wit::Written, WitError> {
            self.with_project(ItemRights::CHANGE, move |p| {
                let written = p.update_item(
                    &id,
                    patch.into(),
                    base.map(Into::into),
                    changed_at.as_deref(),
                    changed_by.as_deref(),
                )?;
                Ok(wit::Written {
                    item: written.item.into(),
                    changed: written.changed,
                    denied: written.denied,
                })
            })
            .await
        }

        async fn comments(&mut self, id: String) -> Result<Vec<wit::Comment>, WitError> {
            self.with_project(ItemRights::READ, move |p| Ok(all(p.comments(&id)?)))
                .await
        }

        async fn add_comment(
            &mut self,
            id: String,
            text: String,
            changed_by: Option<String>,
        ) -> Result<wit::Comment, WitError> {
            self.with_project(ItemRights::CHANGE, move |p| {
                Ok(p.add_comment(&id, &text, changed_by.as_deref())?.into())
            })
            .await
        }

        async fn status_changes(
            &mut self,
            since: String,
        ) -> Result<Vec<wit::StatusChange>, WitError> {
            self.with_project(ItemRights::READ, move |p| {
                Ok(all(p.status_changes(&since)?))
            })
            .await
        }

        async fn milestones(&mut self) -> Result<Vec<wit::Milestone>, WitError> {
            self.with_project(ItemRights::READ, |p| Ok(all(p.milestones()?)))
                .await
        }

        async fn create_milestone(&mut self, title: String) -> Result<String, WitError> {
            self.with_project(ItemRights::CREATE, move |p| p.create_milestone(&title))
                .await
        }

        async fn members(&mut self) -> Result<Vec<wit::Member>, WitError> {
            self.with_project(ItemRights::READ, |p| Ok(all(p.members()?)))
                .await
        }
    }

    fn all<A, B: From<A>>(values: Vec<A>) -> Vec<B> {
        values.into_iter().map(B::from).collect()
    }

    macro_rules! same_fields {
        ($from:ty => $to:path { $($field:ident),* $(,)? }) => {
            impl From<$from> for $to {
                fn from(value: $from) -> Self {
                    Self { $($field: value.$field),* }
                }
            }
        };
    }

    same_fields!(core::Item => wit::Item {
        id, kind, title, description, status, priority, parent, milestone, assignees, deps, tags,
        effort, version, start, until, validity, created, updated,
    });
    same_fields!(wit::Patch => core::Patch {
        kind, title, description, status, priority, parent, milestone, assignees, deps, tags,
        effort, version, start, until, validity,
    });
    same_fields!(core::Comment => wit::Comment { id, author, created, text });
    same_fields!(core::Milestone => wit::Milestone { id, title, date, description });
    same_fields!(core::StatusChange => wit::StatusChange { item, at, to });
    same_fields!(core::Member => wit::Member { id, name, email });
}
