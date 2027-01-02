// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The network behind a plugin's requests.

pub mod client;
pub mod trust;

use std::collections::HashMap;
use std::net::ToSocketAddrs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ureq::http::{header, HeaderMap, Method, Request, Response, Uri};

use crate::rights::name_matches;
use trust::Trust;

/// The longest answer a plugin gets.
const LARGEST_BODY: u64 = 64 * 1024 * 1024;

/// What a host lets its plugins reach, whatever a person allowed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    /// Only these servers, a name or a wildcard each. `None` is no limit.
    pub servers: Option<Vec<String>>,
    /// No address of this machine or of a private network.
    pub outside_only: bool,
    /// The servers, a name or a wildcard each, that may have such an address
    /// all the same.
    pub inside: Vec<String>,
}

/// Why a request got no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("the server is not allowed here")]
    NotAllowed,
    #[error("the server's name is not known")]
    UnknownName,
    #[error("the server refuses the connection")]
    Refused,
    #[error("the server did not answer in time")]
    Timeout,
    #[error("the answer is too large")]
    TooLarge,
    #[error("{0}")]
    Other(String),
}

/// How long a request may take.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Times {
    pub until: Instant,
    pub connect: Option<Duration>,
    pub first_byte: Option<Duration>,
    pub between_bytes: Option<Duration>,
}

/// One value per process; it keeps connections open between calls.
pub struct Network {
    policy: Policy,
    /// The project whose git config counts as well.
    project: Option<PathBuf>,
    trust: OnceLock<Trust>,
    /// The proxy per server, `None` for a direct way.
    ways: Mutex<HashMap<String, Option<String>>>,
    /// A client per proxy, and whether it stays outside private networks.
    agents: Mutex<HashMap<(Option<String>, bool), ureq::Agent>>,
}

impl Network {
    pub fn new(policy: Policy) -> Network {
        Network {
            policy,
            project: None,
            trust: OnceLock::new(),
            ways: Mutex::new(HashMap::new()),
            agents: Mutex::new(HashMap::new()),
        }
    }

    /// The same network with the proxy and the certificates this project's git
    /// config names.
    pub fn of_project(mut self, root: Option<PathBuf>) -> Network {
        self.project = root;
        self
    }

    /// Reads one address for joy itself: the status and the body.
    pub fn read(&self, address: &str, within: Duration) -> Result<(u16, Vec<u8>), SendError> {
        let request = Request::get(address)
            .body(Vec::new())
            .map_err(|e| SendError::Other(e.to_string()))?;
        let times = Times {
            until: Instant::now() + within,
            connect: None,
            first_byte: None,
            between_bytes: None,
        };
        let answer = self.send(request, times)?;
        Ok((answer.status().as_u16(), answer.into_body()))
    }

    /// Sends one request and follows no redirect.
    pub(crate) fn send(
        &self,
        request: Request<Vec<u8>>,
        times: Times,
    ) -> Result<Response<Vec<u8>>, SendError> {
        let host = request.uri().host().unwrap_or_default().to_string();
        self.check_server(&host)?;
        let agent = self.agent_for(request.uri(), &host)?;
        let left = times.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(SendError::Timeout);
        }
        let (mut head, body) = request.into_parts();
        for name in [
            header::HOST,
            header::CONTENT_LENGTH,
            header::TRANSFER_ENCODING,
            header::ACCEPT_ENCODING,
        ] {
            head.headers.remove(name);
        }
        let answer = match body.is_empty() && !takes_body(&head.method) {
            true => run(&agent, Request::from_parts(head, ()), left, times),
            false => run(&agent, Request::from_parts(head, body), left, times),
        };
        let (mut head, mut body) = answer.map_err(said)?.into_parts();
        let body = body
            .with_config()
            .limit(LARGEST_BODY)
            .read_to_vec()
            .map_err(said)?;
        drop_transfer_headers(&mut head.headers);
        Ok(Response::from_parts(head, body))
    }

    fn check_server(&self, host: &str) -> Result<(), SendError> {
        match &self.policy.servers {
            Some(servers) if !listed(servers, host) => Err(SendError::NotAllowed),
            _ => Ok(()),
        }
    }

    fn agent_for(&self, uri: &Uri, host: &str) -> Result<ureq::Agent, SendError> {
        let proxy = self.way(uri)?;
        let outside = self.policy.outside_only && !listed(&self.policy.inside, host);
        if outside && proxy.is_some() {
            check_outside(host, uri)?;
        }
        let kind = (proxy, outside);
        let mut agents = self.agents.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(agent) = agents.get(&kind) {
            return Ok(agent.clone());
        }
        let trust = self.trust.get_or_init(|| {
            let (trust, refused) = Trust::of(joy_core::ca_locations_at(self.project.as_deref()));
            refused.iter().for_each(|said| tracing::warn!("{said}"));
            trust
        });
        let agent = match &kind {
            (None, true) => client::outside_agent(trust, |c| c.max_redirects(0)),
            (proxy, _) => client::agent(proxy.as_deref(), trust, |c| c.max_redirects(0)),
        }
        .map_err(SendError::Other)?;
        agents.insert(kind, agent.clone());
        Ok(agent)
    }

    fn way(&self, uri: &Uri) -> Result<Option<String>, SendError> {
        let server = format!(
            "{}://{}/",
            uri.scheme_str().unwrap_or("https"),
            uri.authority().map(|a| a.as_str()).unwrap_or_default()
        );
        if let Some(way) = self
            .ways
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&server)
        {
            return Ok(way.clone());
        }
        let way = joy_core::vcs::proxy::options_at(&server, self.project.as_deref())
            .map_err(|refused| SendError::Other(refused.sentence))?
            .url()
            .map(str::to_string);
        self.ways
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(server, way.clone());
        Ok(way)
    }
}

fn listed(servers: &[String], host: &str) -> bool {
    servers.iter().any(|known| name_matches(known, host))
}

fn takes_body(method: &Method) -> bool {
    matches!(*method, Method::POST | Method::PUT | Method::PATCH)
}

fn run<B: ureq::AsSendBody>(
    agent: &ureq::Agent,
    request: Request<B>,
    left: Duration,
    times: Times,
) -> Result<Response<ureq::Body>, ureq::Error> {
    let any_method_with_body = !takes_body(request.method()) && std::mem::size_of::<B>() > 0;
    let request = agent
        .configure_request(request)
        .timeout_global(Some(left))
        .timeout_connect(times.connect)
        .timeout_recv_response(times.first_byte)
        .timeout_per_read(times.between_bytes)
        .allow_non_standard_methods(any_method_with_body)
        .build();
    agent.run(request)
}

/// The body is already unpacked, so what described its way here is gone.
fn drop_transfer_headers(headers: &mut HeaderMap) {
    for name in [
        header::CONTENT_ENCODING,
        header::CONTENT_LENGTH,
        header::TRANSFER_ENCODING,
        header::CONNECTION,
    ] {
        headers.remove(name);
    }
}

/// Behind a proxy the proxy looks the name up; what this machine knows about it
/// still counts.
fn check_outside(host: &str, uri: &Uri) -> Result<(), SendError> {
    let name = host.trim_start_matches('[').trim_end_matches(']');
    let port = uri.port_u16().unwrap_or(443);
    let Ok(addresses) = (name, port).to_socket_addrs() else {
        return Ok(());
    };
    let inside = addresses.into_iter().any(|a| client::is_inside(a.ip()));
    match inside {
        true => Err(SendError::NotAllowed),
        false => Ok(()),
    }
}

fn said(error: ureq::Error) -> SendError {
    match error {
        ureq::Error::HostNotFound => SendError::UnknownName,
        ureq::Error::Timeout(_) => SendError::Timeout,
        ureq::Error::BodyExceedsLimit(_) => SendError::TooLarge,
        ureq::Error::Io(e) => match e.kind() {
            std::io::ErrorKind::PermissionDenied => SendError::NotAllowed,
            std::io::ErrorKind::ConnectionRefused => SendError::Refused,
            std::io::ErrorKind::TimedOut => SendError::Timeout,
            _ => SendError::Other(e.to_string()),
        },
        other => SendError::Other(other.to_string()),
    }
}
