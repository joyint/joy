// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The telemetry core of joy's Rust components (JOY-0266-CA, the Rust
//! half of the app's JAPP-01AD-85; rules in the observability ADR,
//! JP-00ED-EE): a `tracing` layer turns every event into an OTel-shaped
//! log record and every span into an OTel-shaped span, both carrying the
//! same resource (service, version, build, session id, project) and
//! both redacted before a sink sees them. The records are the SAME
//! shape the TypeScript core writes, so one incident reads the same in
//! every component.
//!
//! Where records go is a sink's business: the rolling file sink under
//! the personal state directory is the default, so the CLI and the
//! desktop backend keep their last records on the device whatever the
//! telemetry switch says. Exporting them is the frontend's job on the
//! desktop; a CLI has no platform session to export with.

// Nothing of the developer's shell and session reaches the unit tests
// of this crate (JOY-02BB-C7).
#[cfg(test)]
joy_test_env::isolate!();

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::Value;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes as SpanAttributes, Id};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::registry::LookupSpan;

/// The resource every record of this process shares.
#[derive(Clone, Debug, Serialize)]
pub struct Resource {
    #[serde(rename = "service.name")]
    pub service_name: String,
    #[serde(rename = "service.version")]
    pub service_version: String,
    #[serde(rename = "joyint.build")]
    pub build: String,
    /// One id per process run: the key every analysis starts from.
    #[serde(rename = "joyint.session")]
    pub session: String,
    #[serde(rename = "joyint.project", skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

impl Resource {
    pub fn new(service: &str, version: &str) -> Self {
        Self {
            service_name: service.to_string(),
            service_version: version.to_string(),
            build: option_env!("JOY_BUILD_HASH").unwrap_or("").to_string(),
            session: random_hex(8),
            project: None,
        }
    }
}

/// A log record: why something happened (ADR rule 3).
#[derive(Clone, Debug, Serialize)]
pub struct LogRecord {
    pub kind: &'static str,
    #[serde(rename = "timeMs")]
    pub time_ms: i64,
    pub level: String,
    #[serde(rename = "severityNumber")]
    pub severity_number: u8,
    pub message: String,
    pub attributes: BTreeMap<String, Value>,
    #[serde(rename = "traceId", skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    #[serde(rename = "spanId", skip_serializing_if = "Option::is_none")]
    pub span_id: Option<String>,
}

/// A span: what ran, and how long (ADR rule 2).
#[derive(Clone, Debug, Serialize)]
pub struct Span {
    pub kind: &'static str,
    #[serde(rename = "traceId")]
    pub trace_id: String,
    #[serde(rename = "spanId")]
    pub span_id: String,
    #[serde(rename = "parentSpanId", skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<String>,
    pub name: String,
    #[serde(rename = "startMs")]
    pub start_ms: i64,
    #[serde(rename = "endMs")]
    pub end_ms: i64,
    pub attributes: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Where finished records go.
pub trait Sink: Send + Sync {
    fn log(&self, record: &LogRecord);
    fn span(&self, span: &Span);
}

// ---- redaction (ADR rule 5) -------------------------------------------

const SECRET_KEYS: &[&str] = &[
    "passphrase",
    "password",
    "token",
    "secret",
    "authorization",
    "cookie",
    "session_env",
    "api_key",
    "api-key",
    "apikey",
];
pub const REDACTED: &str = "[redacted]";

fn secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SECRET_KEYS.iter().any(|s| lower.contains(s))
}

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '=' | '+' | '/' | '.' | '~')
}

/// Secrets by shape inside free text (ADR rule 5): joy delegation,
/// session and recovery keys, GitHub and GitLab tokens, HTTP `Basic`,
/// `Bearer` and `token` credentials, the value of an `Authorization`
/// header, and the password in a URL's userinfo
/// (`https://user:secret@host` keeps `user`).
///
/// The one redaction of joy's Rust components: the telemetry layer runs
/// every message, attribute and span error through it, and a host that
/// writes text of its own into a log (the platform, the desktop backend)
/// calls it before it does.
pub fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i < text.len() {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let rest = &text[i..];
        let prev = text[..i].chars().next_back();
        if let Some((keep, skip)) = secret_at(rest, prev) {
            out.push_str(&text[copied..i + keep]);
            out.push_str(REDACTED);
            i += keep + skip;
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Token shapes by their published prefix, with the least body length
/// that makes the match a credential rather than a word.
const PREFIXED: &[(&str, usize)] = &[
    ("joy_t_", 20),
    ("joy_s_", 20),
    ("joy_r_", 16),
    ("github_pat_", 16),
    ("ghp_", 16),
    ("gho_", 16),
    ("ghu_", 16),
    ("ghs_", 16),
    ("ghr_", 16),
    ("glpat-", 16),
];

/// HTTP credential schemes, written as they are sent.
const SCHEMES: &[(&str, usize)] = &[("Basic ", 8), ("Bearer ", 8), ("bearer ", 8)];

/// `token <x>` is also an English phrase, so only a long body with a
/// digit in it counts.
const TOKEN_SCHEMES: &[&str] = &["token ", "Token "];

/// A secret starting at the front of `rest`: how many bytes of it stay
/// (a header name, a URL's user) and how many after them are replaced.
fn secret_at(rest: &str, prev: Option<char>) -> Option<(usize, usize)> {
    let at_word_start = !prev.is_some_and(|c| c.is_ascii_alphanumeric());
    if at_word_start {
        for (prefix, min) in PREFIXED {
            if let Some(body) = rest.strip_prefix(prefix) {
                let len = token_len(body);
                if len >= *min {
                    return Some((0, prefix.len() + len));
                }
            }
        }
        for (scheme, min) in SCHEMES {
            if let Some(body) = rest.strip_prefix(scheme) {
                let len = token_len(body);
                if len >= *min {
                    return Some((0, scheme.len() + len));
                }
            }
        }
        for scheme in TOKEN_SCHEMES {
            if let Some(body) = rest.strip_prefix(scheme) {
                let len = token_len(body);
                if len >= 20 && body[..len].bytes().any(|b| b.is_ascii_digit()) {
                    return Some((0, scheme.len() + len));
                }
            }
        }
        if let Some(found) = authorization_value(rest) {
            return Some(found);
        }
    }
    url_password(rest)
}

/// Bytes of `text` from its start that can belong to a token.
fn token_len(text: &str) -> usize {
    text.find(|c: char| !token_char(c)).unwrap_or(text.len())
}

/// `Authorization: <value>` or `"authorization": "<value>"`: the header
/// name stays, its value up to the end of the line or the closing quote
/// goes, whatever scheme it uses.
fn authorization_value(rest: &str) -> Option<(usize, usize)> {
    const NAME: &str = "authorization";
    let head = rest.get(..NAME.len())?;
    if !head.eq_ignore_ascii_case(NAME) {
        return None;
    }
    let after = &rest[NAME.len()..];
    let sep = after.find(|c: char| !matches!(c, '"' | '\'' | ' ' | '\t'))?;
    if !matches!(after[sep..].chars().next(), Some(':' | '=')) {
        return None;
    }
    let value_start = sep
        + 1
        + after[sep + 1..]
            .find(|c: char| !matches!(c, '"' | '\'' | ' ' | '\t'))
            .unwrap_or(after.len() - sep - 1);
    let value = &after[value_start..];
    let len = value
        .find(['"', '\'', '\n', '\r', ',', ';', '}'])
        .unwrap_or(value.len());
    let len = value[..len].trim_end().len();
    (len > 0).then_some((NAME.len() + value_start, len))
}

/// `scheme://user:password@host`: the user stays, the password goes. A
/// userinfo without a colon is a user name (`ssh://git@host`); a token
/// standing there alone is caught by its prefix.
fn url_password(rest: &str) -> Option<(usize, usize)> {
    let authority = rest.strip_prefix("://")?;
    let end = authority
        .find(|c: char| matches!(c, '/' | '?' | '#' | '"' | '\'' | '<' | '>') || c.is_whitespace())
        .unwrap_or(authority.len());
    let userinfo = &authority[..authority[..end].rfind('@')?];
    let colon = userinfo.find(':')?;
    let password = userinfo.len() - colon - 1;
    (password > 0).then_some((3 + colon + 1, password))
}

fn redact_value(key: &str, value: Value) -> Value {
    if secret_key(key) {
        return Value::String(REDACTED.into());
    }
    match value {
        Value::String(s) => Value::String(redact_text(&s)),
        other => other,
    }
}

// ---- the tracing layer -----------------------------------------------

fn random_hex(bytes: usize) -> String {
    let raw = uuid::Uuid::new_v4();
    raw.as_bytes()[..bytes]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn severity(level: &Level) -> (&'static str, u8) {
    match *level {
        Level::TRACE => ("debug", 1),
        Level::DEBUG => ("debug", 5),
        Level::INFO => ("info", 9),
        Level::WARN => ("warn", 13),
        Level::ERROR => ("error", 17),
    }
}

/// Fields of a span or event, as JSON values with the message apart.
#[derive(Default)]
struct Fields {
    message: String,
    attributes: BTreeMap<String, Value>,
}

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let text = format!("{value:?}");
        if field.name() == "message" {
            self.message = text;
        } else {
            self.attributes.insert(
                field.name().to_string(),
                redact_value(field.name(), Value::String(text)),
            );
        }
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.attributes.insert(
                field.name().to_string(),
                redact_value(field.name(), Value::String(value.to_string())),
            );
        }
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.attributes.insert(
            field.name().to_string(),
            redact_value(field.name(), value.into()),
        );
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.attributes.insert(
            field.name().to_string(),
            redact_value(field.name(), value.into()),
        );
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.attributes.insert(
            field.name().to_string(),
            redact_value(field.name(), value.into()),
        );
    }
    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.attributes.insert(
            field.name().to_string(),
            redact_value(field.name(), Value::String(value.to_string())),
        );
    }
}

/// What the layer remembers per open span.
struct OpenSpan {
    trace_id: String,
    span_id: String,
    parent_span_id: Option<String>,
    name: String,
    start_ms: i64,
    attributes: BTreeMap<String, Value>,
    error: Option<String>,
}

/// The layer: events become log records, closed spans become spans, both
/// go to every sink. Filtering by level happens here, from `level()`.
pub struct TelemetryLayer {
    resource: Arc<Mutex<Resource>>,
    sinks: Vec<Arc<dyn Sink>>,
    max_level: Level,
}

impl TelemetryLayer {
    pub fn new(resource: Resource, sinks: Vec<Arc<dyn Sink>>, max_level: Level) -> Self {
        Self {
            resource: Arc::new(Mutex::new(resource)),
            sinks,
            max_level,
        }
    }

    /// The shared resource handle: the host sets the project once it
    /// knows it.
    pub fn resource(&self) -> Arc<Mutex<Resource>> {
        self.resource.clone()
    }
}

impl<S> Layer<S> for TelemetryLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn enabled(&self, metadata: &tracing::Metadata<'_>, _ctx: Context<'_, S>) -> bool {
        *metadata.level() <= self.max_level
    }

    fn on_new_span(&self, attrs: &SpanAttributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let parent = span.parent().and_then(|p| {
            p.extensions()
                .get::<OpenSpan>()
                .map(|o| (o.trace_id.clone(), o.span_id.clone()))
        });
        let mut fields = Fields::default();
        attrs.record(&mut fields);
        span.extensions_mut().insert(OpenSpan {
            trace_id: parent
                .as_ref()
                .map(|(t, _)| t.clone())
                .unwrap_or_else(|| random_hex(16)),
            span_id: random_hex(8),
            parent_span_id: parent.map(|(_, s)| s),
            name: span.name().to_string(),
            start_ms: now_ms(),
            attributes: fields.attributes,
            error: None,
        });
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        // Redacted once, for the record and for the span it may fail: an
        // error text is as free as any message.
        let message = redact_text(&fields.message);
        let (level, severity_number) = severity(event.metadata().level());
        let current = ctx.event_span(event).and_then(|span| {
            span.extensions()
                .get::<OpenSpan>()
                .map(|o| (o.trace_id.clone(), o.span_id.clone()))
        });
        // an error event inside a span marks the span as failed
        if *event.metadata().level() == Level::ERROR {
            if let Some(span) = ctx.event_span(event) {
                if let Some(open) = span.extensions_mut().get_mut::<OpenSpan>() {
                    open.error.get_or_insert_with(|| message.clone());
                }
            }
        }
        let record = LogRecord {
            kind: "log",
            time_ms: now_ms(),
            level: level.to_string(),
            severity_number,
            message,
            attributes: fields.attributes,
            trace_id: current.as_ref().map(|(t, _)| t.clone()),
            span_id: current.map(|(_, s)| s),
        };
        for sink in &self.sinks {
            sink.log(&record);
        }
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        let Some(open) = span.extensions_mut().remove::<OpenSpan>() else {
            return;
        };
        let finished = Span {
            kind: "span",
            trace_id: open.trace_id,
            span_id: open.span_id,
            parent_span_id: open.parent_span_id,
            name: open.name,
            start_ms: open.start_ms,
            end_ms: now_ms(),
            attributes: open.attributes,
            error: open.error,
        };
        for sink in &self.sinks {
            sink.span(&finished);
        }
    }
}

// ---- sinks -------------------------------------------------------------

/// JSON lines into a rolling file: past `roll_bytes` the current file
/// becomes `.1` and a fresh one starts, so the history spans roughly two
/// files and never grows without bound.
pub struct FileSink {
    path: PathBuf,
    roll_bytes: u64,
    lock: Mutex<()>,
}

impl FileSink {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            roll_bytes: 5 * 1024 * 1024,
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// One finished JSON line into the file - the sink's own records, or a
    /// line another process handed over (the desktop frontend's records
    /// arrive this way, JAPP-01AE-E5). A handed-over line is redacted here
    /// too: this file is the last place a secret could still be stopped.
    ///
    /// The file is the person's alone (0600 on unix) from its first byte:
    /// it is created with that mode, and one found wider is narrowed when
    /// it is opened. Windows protects it by the inherited ACL of the
    /// person's state directory.
    pub fn append_line(&self, line: &str) {
        let line = redact_text(line);
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(meta) = std::fs::metadata(&self.path) {
            if meta.len() >= self.roll_bytes {
                let rolled = self.path.with_extension("jsonl.1");
                let _ = std::fs::rename(&self.path, rolled);
            }
        }
        let Ok(mut file) = open_private_append(&self.path) else {
            return; // a full or missing disk must not take the process down
        };
        let _ = file
            .write_all(line.as_bytes())
            .and_then(|_| file.write_all(b"\n"));
    }

    /// The last `max` lines of the current file, newest last: what a
    /// feedback report attaches while telemetry is off.
    pub fn tail(&self, max: usize) -> Vec<String> {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(max);
        lines[start..].iter().map(|l| l.to_string()).collect()
    }
}

impl Sink for FileSink {
    fn log(&self, record: &LogRecord) {
        if let Ok(line) = serde_json::to_string(record) {
            self.append_line(&line);
        }
    }
    fn span(&self, span: &Span) {
        if let Ok(line) = serde_json::to_string(span) {
            self.append_line(&line);
        }
    }
}

/// Open `path` for appending, created 0600 on unix and narrowed to 0600
/// if it already exists with more.
#[cfg(unix)]
fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    let mode = file.metadata()?.permissions().mode();
    if mode & 0o077 != 0 {
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

/// Records kept in memory, for tests and for hosts that want to look.
#[derive(Default)]
pub struct MemorySink {
    pub logs: Mutex<Vec<LogRecord>>,
    pub spans: Mutex<Vec<Span>>,
}

impl Sink for MemorySink {
    fn log(&self, record: &LogRecord) {
        self.logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(record.clone());
    }
    fn span(&self, span: &Span) {
        self.spans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(span.clone());
    }
}

// ---- level and paths ---------------------------------------------------

/// The level records are kept at: `JOY_LOG` in the environment, else
/// `telemetry.level` in the personal config (`~/.config/joy/config.yaml`,
/// JAPP-01B2-35: a file only, no UI - pros only), else `info`.
pub fn level() -> Level {
    let from_env = std::env::var("JOY_LOG")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let from_config = || {
        let text = std::fs::read_to_string(joy_core::store::global_config_path()).ok()?;
        let doc: Value = serde_yaml_ng::from_str(&text).ok()?;
        doc.get("telemetry")?
            .get("level")?
            .as_str()
            .map(str::to_string)
    };
    parse_level(from_env.or_else(from_config).as_deref()).unwrap_or(Level::INFO)
}

fn parse_level(text: Option<&str>) -> Option<Level> {
    match text?.trim().to_ascii_lowercase().as_str() {
        "error" => Some(Level::ERROR),
        "warn" | "warning" => Some(Level::WARN),
        "info" => Some(Level::INFO),
        "debug" => Some(Level::DEBUG),
        "trace" => Some(Level::TRACE),
        _ => None,
    }
}

/// The telemetry file of this machine's person: `<state>/joy/telemetry.jsonl`.
pub fn default_file() -> PathBuf {
    joy_core::store::state_base_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("joy")
        .join("telemetry.jsonl")
}

/// What `init` hands back: the resource handle (set the project when it
/// is known) and the file the records go to.
pub struct Telemetry {
    pub resource: Arc<Mutex<Resource>>,
    pub file: PathBuf,
}

/// Install the layer as the process's tracing subscriber with the file
/// sink. A subscriber already installed (a host with its own) wins, and
/// the returned handle then only names the file that would have been
/// written.
pub fn init(service: &str, version: &str) -> Telemetry {
    use tracing_subscriber::layer::SubscriberExt;
    let file = default_file();
    let sink: Arc<dyn Sink> = Arc::new(FileSink::new(file.clone()));
    let layer = TelemetryLayer::new(Resource::new(service, version), vec![sink], level());
    let resource = layer.resource();
    let subscriber = tracing_subscriber::registry().with(layer);
    let _ = tracing::subscriber::set_global_default(subscriber);
    Telemetry { resource, file }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    fn with_layer<F: FnOnce()>(sink: Arc<MemorySink>, f: F) {
        let layer = TelemetryLayer::new(
            Resource::new("joy-test", "0.0.0"),
            vec![sink as Arc<dyn Sink>],
            Level::DEBUG,
        );
        let subscriber = tracing_subscriber::registry().with(layer);
        tracing::subscriber::with_default(subscriber, f);
    }

    #[test]
    fn events_become_records_and_spans_nest_with_their_error() {
        let sink = Arc::new(MemorySink::default());
        with_layer(sink.clone(), || {
            let outer = tracing::info_span!("click", view = "board");
            let _o = outer.enter();
            {
                let inner = tracing::info_span!("rpc", method = "ListItems");
                let _i = inner.enter();
                tracing::error!(item = "JAPP-1", "boom");
            }
            tracing::info!("decided");
        });
        let logs = sink.logs.lock().unwrap();
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0].level, "error");
        assert_eq!(logs[0].attributes["item"], "JAPP-1");
        let spans = sink.spans.lock().unwrap();
        assert_eq!(
            spans.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["rpc", "click"]
        );
        let rpc = &spans[0];
        let click = &spans[1];
        assert_eq!(rpc.parent_span_id.as_deref(), Some(click.span_id.as_str()));
        assert_eq!(rpc.trace_id, click.trace_id);
        assert_eq!(rpc.error.as_deref(), Some("boom"));
        assert_eq!(logs[0].span_id.as_deref(), Some(rpc.span_id.as_str()));
        assert_eq!(logs[1].span_id.as_deref(), Some(click.span_id.as_str()));
    }

    #[test]
    fn secrets_are_redacted_by_key_and_by_shape() {
        let sink = Arc::new(MemorySink::default());
        with_layer(sink.clone(), || {
            tracing::warn!(
                passphrase = "seven nations army",
                note = "sent Bearer abcdefghijklmnop today",
                item = "X",
                "redeemed joy_t_abcdefghijklmnopqrstuvwxyz0123456789 now"
            );
        });
        let logs = sink.logs.lock().unwrap();
        assert_eq!(logs[0].message, "redeemed [redacted] now");
        assert_eq!(logs[0].attributes["passphrase"], "[redacted]");
        assert_eq!(logs[0].attributes["note"], "sent [redacted] today");
        assert_eq!(logs[0].attributes["item"], "X");
        assert_eq!(redact_text("Basic abc"), "Basic abc"); // too short to be a credential
        assert_eq!(redact_text("no secrets here"), "no secrets here");
    }

    /// Every secret shape joy or a forge hands out, in free text.
    #[test]
    fn every_secret_shape_is_redacted() {
        let body = "AbCdEf0123456789xyzQRS";
        for prefix in [
            "joy_t_",
            "joy_s_",
            "joy_r_",
            "github_pat_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "glpat-",
        ] {
            let text = format!("got {prefix}{body} here");
            assert_eq!(redact_text(&text), "got [redacted] here", "{prefix}");
        }
        assert_eq!(
            redact_text("hdr Bearer abcdefghijklmnop end"),
            "hdr [redacted] end"
        );
        assert_eq!(
            redact_text("hdr token 0123456789abcdefghij0123 end"),
            "hdr [redacted] end"
        );
        assert_eq!(
            redact_text("Authorization: custom-scheme s3cr3t"),
            "Authorization: [redacted]"
        );
        assert_eq!(
            redact_text(r#"{"authorization": "Bearer x", "item": "JOY-1"}"#),
            r#"{"authorization": "[redacted]", "item": "JOY-1"}"#
        );
        assert_eq!(
            redact_text("clone https://x-access-token:s3cr3t@github.com/a/b failed"),
            "clone https://x-access-token:[redacted]@github.com/a/b failed"
        );
        assert_eq!(
            redact_text("push https://ghp_abcdefghijklmnop0123@github.com/a/b"),
            "push https://[redacted]@github.com/a/b"
        );
    }

    /// What must stay readable: words that only look like a scheme, a
    /// user without a password, a prefix inside a longer word.
    #[test]
    fn plain_text_survives_redaction() {
        for text in [
            "the token expired yesterday",
            "authorization failed: guard denied",
            "ssh://git@github.com/joyint/joy.git",
            "https://github.com/joyint/joy",
            "thighs_and_knees_are_sore_today",
            "Basic abc",
            "Grüße, token ünd Bearer ä",
        ] {
            assert_eq!(redact_text(text), text);
        }
    }

    /// An error event's text marks its span as failed, and that error
    /// text is redacted like every other field (it was not).
    #[test]
    fn a_span_error_is_redacted() {
        let sink = Arc::new(MemorySink::default());
        with_layer(sink.clone(), || {
            let span = tracing::info_span!("push");
            let _s = span.enter();
            tracing::error!("push to https://u:hunter2hunter2@forge.example failed");
        });
        let spans = sink.spans.lock().unwrap();
        assert_eq!(
            spans[0].error.as_deref(),
            Some("push to https://u:[redacted]@forge.example failed")
        );
    }

    /// The telemetry file is the person's alone from its first byte,
    /// whatever the umask, and an older wider file is narrowed.
    #[cfg(unix)]
    #[test]
    fn the_telemetry_file_is_private_from_the_first_byte() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("joy-telemetry-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("telemetry.jsonl");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        // The widest umask there is: whatever the file gets, it got
        // from joy. umask is per process, and nextest runs each test in
        // its own.
        // SAFETY: umask has no preconditions.
        let old = unsafe { libc::umask(0) };
        FileSink::new(path.clone()).append_line("{}");
        unsafe { libc::umask(old) };
        assert_eq!(mode(&path), 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        FileSink::new(path.clone()).append_line("{}");
        assert_eq!(mode(&path), 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A line another process hands over is redacted on its way in.
    #[test]
    fn a_handed_over_line_is_redacted() {
        let dir = std::env::temp_dir().join(format!("joy-telemetry-line-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sink = FileSink::new(dir.join("telemetry.jsonl"));
        sink.append_line(r#"{"message":"sent ghp_abcdefghijklmnop0123"}"#);
        assert_eq!(sink.tail(1), [r#"{"message":"sent [redacted]"}"#]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_level_parses_and_defaults_to_info() {
        assert_eq!(parse_level(Some("DEBUG")), Some(Level::DEBUG));
        assert_eq!(parse_level(Some("warning")), Some(Level::WARN));
        assert_eq!(parse_level(Some("loud")), None);
        assert_eq!(parse_level(None), None);
    }

    #[test]
    fn the_file_sink_appends_lines_and_rolls_over() {
        let dir = std::env::temp_dir().join(format!("joy-telemetry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut sink = FileSink::new(dir.join("telemetry.jsonl"));
        sink.roll_bytes = 200;
        let record = LogRecord {
            kind: "log",
            time_ms: 1,
            level: "info".into(),
            severity_number: 9,
            message: "x".repeat(120),
            attributes: BTreeMap::new(),
            trace_id: None,
            span_id: None,
        };
        sink.log(&record);
        sink.log(&record); // past 200 bytes: the next append rolls
        sink.log(&record);
        assert!(dir.join("telemetry.jsonl.1").exists());
        assert_eq!(sink.tail(10).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
