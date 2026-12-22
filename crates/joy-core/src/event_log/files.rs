// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The files of the event log (decision JOY-02FF-73).
//!
//! While a UTC day is open, every writer appends to a file of its own:
//! `.joy/logs/<YYYY-MM-DD>/<b8>-<w8>.yaml`, where `b8` is the first eight
//! hex digits of sha256(branch name) and `w8` those of
//! sha256(machine identity + absolute project path). The name is
//! computed, never remembered: the same checkout on the same branch
//! always arrives at the same file, two machines or two working
//! directories never share one, so two lines of development never
//! append to the same file and git merges them without a conflict.
//!
//! `joy log flush` folds the closed UTC days into one immutable file per
//! day, `.joy/logs/<YYYY-MM-DD>-<h8>.yaml` (`h8` = sha256 of the file's
//! bytes). Each folded line carries `w` (the file it came from) and `n`
//! (its line number there), which is the event's identity: a reader that
//! meets one event twice (two lines of development flushed the same day)
//! shows it once. A flush file is never changed and never deleted; events
//! that arrive after a day was flushed get a further flush file. The old
//! `<YYYY-MM-DD>.log` files of joy before are read beside the new ones
//! and `joy log flush` converts them like any other day.
//!
//! All times are UTC with milliseconds. Tools convert to local time only
//! when they print.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::JoyError;
use crate::store;

/// The writer identity of the lines that came from an old `.log` file.
pub const LEGACY_WRITER: &str = "00000000-00000000";

/// The writer identity of the events the 2026-12 item migration wrote:
/// the `updated` an item file held, kept as an event when the log had
/// nothing as recent (JOY-02FF-73).
pub const MIGRATION_WRITER: &str = "00000000-00000001";

/// The input of `b8` when HEAD names no branch (a detached HEAD).
pub const DETACHED: &str = "HEAD";

/// The input of `b8` when the project is not in a git repository.
pub const NO_REPOSITORY: &str = "";

/// One event as the files hold it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The UTC day the event belongs to.
    pub day: String,
    /// The writer file it was written to (`b8-w8`), or one of the
    /// reserved writers above.
    pub w: String,
    /// Its line number in that writer's file, from 1.
    pub n: u32,
    pub at: String,
    pub target: String,
    pub event: String,
    pub by: String,
    pub details: Option<String>,
}

impl Line {
    fn key(&self) -> (String, String, u32) {
        (self.day.clone(), self.w.clone(), self.n)
    }
}

// ---------------------------------------------------------------- names

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn short_hash(text: &str) -> String {
    sha256_hex(text.as_bytes())[..8].to_string()
}

/// The branch this checkout writes for: HEAD's branch, `HEAD` when HEAD
/// is detached, the empty string when the project is in no repository.
pub fn branch_label(root: &Path) -> String {
    match git2::Repository::discover(root) {
        Err(_) => NO_REPOSITORY.to_string(),
        Ok(repo) => repo
            .find_reference("HEAD")
            .ok()
            .and_then(|head| head.symbolic_target().ok().flatten().map(String::from))
            .and_then(|t| t.strip_prefix("refs/heads/").map(String::from))
            .unwrap_or_else(|| DETACHED.to_string()),
    }
}

/// The name of this machine: what `hostname` prints on unix, the
/// computer name on Windows. Stable across runs of joy; it only has to
/// tell two machines apart, never to be secret.
pub fn machine_identity() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is valid for its length, gethostname writes
        // at most that many bytes.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            return String::from_utf8_lossy(&buf[..end]).into_owned();
        }
        String::new()
    }
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
    #[cfg(not(any(unix, windows)))]
    {
        String::new()
    }
}

/// The writer name of this checkout on its current branch: `b8-w8`.
pub fn writer_name(root: &Path) -> String {
    let project = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    format!(
        "{}-{}",
        short_hash(&branch_label(root)),
        short_hash(&format!("{}\n{}", machine_identity(), project.display()))
    )
}

fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn is_hex8(s: &str) -> bool {
    s.len() == 8
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// `b8-w8`: the stem of a writer file.
fn is_writer_stem(s: &str) -> bool {
    s.len() == 17 && s.as_bytes()[8] == b'-' && is_hex8(&s[..8]) && is_hex8(&s[9..])
}

pub fn log_dir(root: &Path) -> PathBuf {
    store::joy_dir(root).join(store::LOG_DIR)
}

fn rel(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

// ---------------------------------------------------------------- layout

/// The files that hold one UTC day.
#[derive(Debug, Default, Clone)]
pub struct DayFiles {
    /// `<day>.log` of joy before.
    pub legacy: Option<PathBuf>,
    /// `<day>/<b8>-<w8>.yaml`, sorted.
    pub writers: Vec<PathBuf>,
    /// `<day>-<h8>.yaml`, sorted.
    pub flushes: Vec<PathBuf>,
}

impl DayFiles {
    fn is_empty(&self) -> bool {
        self.legacy.is_none() && self.writers.is_empty() && self.flushes.is_empty()
    }
}

/// Every day the log holds, oldest first.
pub fn days(root: &Path) -> Result<BTreeMap<String, DayFiles>, JoyError> {
    let dir = log_dir(root);
    let mut out: BTreeMap<String, DayFiles> = BTreeMap::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(out);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        if path.is_dir() {
            if !is_day(&name) {
                continue;
            }
            let mut writers: Vec<PathBuf> = fs::read_dir(&path)
                .map_err(|e| JoyError::ReadFile {
                    path: path.clone(),
                    source: e,
                })?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().is_some_and(|x| x == "yaml")
                        && p.file_stem()
                            .is_some_and(|s| is_writer_stem(&s.to_string_lossy()))
                })
                .collect();
            writers.sort();
            if !writers.is_empty() {
                out.entry(name).or_default().writers = writers;
            }
        } else if let Some(day) = name.strip_suffix(".log").filter(|d| is_day(d)) {
            out.entry(day.to_string()).or_default().legacy = Some(path);
        } else if let Some(stem) = name.strip_suffix(".yaml") {
            if stem.len() == 19
                && is_day(&stem[..10])
                && &stem[10..11] == "-"
                && is_hex8(&stem[11..])
            {
                out.entry(stem[..10].to_string())
                    .or_default()
                    .flushes
                    .push(path);
            }
        }
    }
    for files in out.values_mut() {
        files.flushes.sort();
    }
    out.retain(|_, f| !f.is_empty());
    Ok(out)
}

// ---------------------------------------------------------------- format

/// A YAML double-quoted scalar. JSON's escapes are a subset of YAML's.
fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// `- { at: …, target: …, event: …, by: …, details: … }`, the line a
/// writer file holds.
pub fn writer_line(at: &str, target: &str, event: &str, by: &str, details: Option<&str>) -> String {
    let mut s = format!(
        "- {{ at: {}, target: {}, event: {}, by: {}",
        quote(at),
        quote(target),
        event,
        quote(by)
    );
    if let Some(d) = details {
        s.push_str(", details: ");
        s.push_str(&quote(d));
    }
    s.push_str(" }");
    s
}

/// The same event as a flush file holds it: `w` and `n` after `at`.
fn flush_line(line: &Line) -> String {
    let mut s = format!(
        "- {{ at: {}, w: {}, n: {}, target: {}, event: {}, by: {}",
        quote(&line.at),
        quote(&line.w),
        line.n,
        quote(&line.target),
        line.event,
        quote(&line.by)
    );
    if let Some(d) = &line.details {
        s.push_str(", details: ");
        s.push_str(&quote(d));
    }
    s.push_str(" }");
    s
}

/// The fields of one `- { k: v, … }` line, or None when it is not one
/// joy wrote. Values are a double-quoted scalar or a bare word.
fn parse_fields(line: &str) -> Option<Vec<(String, String)>> {
    let inner = line.trim().strip_prefix("- {")?.strip_suffix('}')?.trim();
    let mut out = Vec::new();
    let mut rest = inner;
    while !rest.is_empty() {
        let colon = rest.find(':')?;
        let key = rest[..colon].trim().to_string();
        rest = rest[colon + 1..].trim_start();
        let (value, after) = if rest.starts_with('"') {
            // find the closing quote, honouring backslash escapes
            let bytes = rest.as_bytes();
            let mut i = 1;
            while i < bytes.len() {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'"' => break,
                    _ => i += 1,
                }
            }
            if i >= bytes.len() {
                return None;
            }
            let v: String = serde_json::from_str(&rest[..=i]).ok()?;
            (v, &rest[i + 1..])
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            (rest[..end].trim().to_string(), &rest[end..])
        };
        out.push((key, value));
        rest = after.trim_start();
        if let Some(r) = rest.strip_prefix(',') {
            rest = r.trim_start();
        } else if !rest.is_empty() {
            return None;
        }
    }
    Some(out)
}

fn field<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// A file split into its header lines and the lines after `events:`.
struct Parts<'a> {
    header: Vec<&'a str>,
    events: Vec<&'a str>,
}

fn split(text: &str) -> Parts<'_> {
    let mut header = Vec::new();
    let mut events = Vec::new();
    let mut in_events = false;
    for line in text.lines() {
        if in_events {
            if !line.trim().is_empty() {
                events.push(line);
            }
        } else if line == "events:" || line == "events: []" {
            in_events = true;
        } else {
            header.push(line);
        }
    }
    Parts { header, events }
}

fn header_value<'a>(header: &[&'a str], key: &str) -> Option<&'a str> {
    header
        .iter()
        .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix(": ")))
}

fn unquote(v: &str) -> String {
    serde_json::from_str::<String>(v).unwrap_or_else(|_| v.to_string())
}

/// The checksum of a writer file: sha256 over its `branch:` and `day:`
/// lines and every event line, each with its newline.
fn writer_checksum(branch_line: &str, day_line: &str, events: &[&str]) -> String {
    let mut text = format!("{branch_line}\n{day_line}\n");
    for e in events {
        text.push_str(e);
        text.push('\n');
    }
    format!("sha256:{}", sha256_hex(text.as_bytes()))
}

/// The checksum of a flush file: sha256 over its `day:` line and every
/// event line, each with its newline.
fn flush_checksum(day_line: &str, events: &[String]) -> String {
    let mut text = format!("{day_line}\n");
    for e in events {
        text.push_str(e);
        text.push('\n');
    }
    format!("sha256:{}", sha256_hex(text.as_bytes()))
}

fn render_writer(branch_line: &str, day_line: &str, events: &[&str]) -> String {
    let last = events.last().and_then(|l| parse_fields(l));
    let by = last
        .as_ref()
        .and_then(|f| field(f, "by"))
        .unwrap_or_default();
    let at = last
        .as_ref()
        .and_then(|f| field(f, "at"))
        .unwrap_or_default();
    let mut out = format!(
        "{branch_line}\n{day_line}\nchecksum: {{ value: {}, by: {}, at: {}, events: {} }}\nevents:\n",
        quote(&writer_checksum(branch_line, day_line, events)),
        quote(by),
        quote(at),
        events.len()
    );
    for e in events {
        out.push_str(e);
        out.push('\n');
    }
    out
}

fn line_from_fields(day: &str, w: &str, n: u32, f: &[(String, String)]) -> Option<Line> {
    Some(Line {
        day: day.to_string(),
        w: w.to_string(),
        n,
        at: field(f, "at")?.to_string(),
        target: field(f, "target")?.to_string(),
        event: field(f, "event")?.to_string(),
        by: field(f, "by").unwrap_or_default().to_string(),
        details: field(f, "details").map(String::from),
    })
}

fn read(path: &Path) -> Result<String, JoyError> {
    fs::read_to_string(path).map_err(|e| JoyError::ReadFile {
        path: path.to_path_buf(),
        source: e,
    })
}

fn write_atomic(path: &Path, text: &str) -> Result<(), JoyError> {
    let tmp = path.with_extension("yaml.tmp");
    fs::write(&tmp, text).map_err(|e| JoyError::WriteFile {
        path: tmp.clone(),
        source: e,
    })?;
    fs::rename(&tmp, path).map_err(|e| JoyError::WriteFile {
        path: path.to_path_buf(),
        source: e,
    })
}

// ---------------------------------------------------------------- reading

fn writer_lines(day: &str, path: &Path) -> Result<Vec<Line>, JoyError> {
    let text = read(path)?;
    let w = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    Ok(split(&text)
        .events
        .iter()
        .enumerate()
        .filter_map(|(i, l)| line_from_fields(day, &w, i as u32 + 1, &parse_fields(l)?))
        .collect())
}

fn flush_lines(day: &str, path: &Path) -> Result<Vec<Line>, JoyError> {
    let text = read(path)?;
    Ok(split(&text)
        .events
        .iter()
        .filter_map(|l| {
            let f = parse_fields(l)?;
            let n = field(&f, "n")?.parse().ok()?;
            line_from_fields(day, field(&f, "w")?, n, &f)
        })
        .collect())
}

/// The lines of an old `.log` file. THE READER OF THE OLD FILES: joy
/// before wrote `TIMESTAMP TARGET EVENT ["DETAILS"] [USER]`, one event per
/// line. An event's identity is the old writer and its line number.
fn legacy_lines(day: &str, path: &Path) -> Result<Vec<Line>, JoyError> {
    let text = read(path)?;
    Ok(text
        .lines()
        .enumerate()
        .filter_map(|(i, l)| {
            let e = super::parse_log_line(l)?;
            Some(Line {
                day: day.to_string(),
                w: LEGACY_WRITER.to_string(),
                n: i as u32 + 1,
                at: e.timestamp,
                target: e.target,
                event: e.event_type,
                by: e.user.id().to_string(),
                details: e.details,
            })
        })
        .collect())
}

/// Every event of one day, each once, oldest first.
pub fn day_lines(day: &str, files: &DayFiles) -> Result<Vec<Line>, JoyError> {
    let mut seen: BTreeSet<(String, String, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    let mut take = |lines: Vec<Line>, out: &mut Vec<Line>| {
        for l in lines {
            if seen.insert(l.key()) {
                out.push(l);
            }
        }
    };
    for p in &files.flushes {
        take(flush_lines(day, p)?, &mut out);
    }
    if let Some(p) = &files.legacy {
        take(legacy_lines(day, p)?, &mut out);
    }
    for p in &files.writers {
        take(writer_lines(day, p)?, &mut out);
    }
    out.sort_by(|a, b| (&a.at, &a.w, a.n).cmp(&(&b.at, &b.w, b.n)));
    Ok(out)
}

// ---------------------------------------------------------------- writing

/// Append one event to this checkout's file of the event's UTC day.
/// Returns the path relative to `root`, for staging.
pub fn append(
    root: &Path,
    at: &str,
    target: &str,
    event: &str,
    by: &str,
    details: Option<&str>,
) -> Result<String, JoyError> {
    let day = &at[..10];
    let dir = log_dir(root).join(day);
    fs::create_dir_all(&dir).map_err(|e| JoyError::CreateDir {
        path: dir.clone(),
        source: e,
    })?;
    // Two joy processes of one checkout (an agent and its person) may
    // write at the same moment: the file is rewritten whole, so the
    // writers of one checkout take turns.
    let lock_path = log_dir(root).join(".lock");
    let _lock = crate::util::file_lock::exclusive(&lock_path, crate::util::file_lock::DEFAULT_WAIT)
        .map_err(|e| JoyError::WriteFile {
            path: lock_path.clone(),
            source: std::io::Error::other(e.to_string()),
        })?;
    let path = dir.join(format!("{}.yaml", writer_name(root)));
    let existing = if path.exists() {
        read(&path)?
    } else {
        String::new()
    };
    let parts = split(&existing);
    let branch_line = header_value(&parts.header, "branch")
        .map(|v| format!("branch: {v}"))
        .unwrap_or_else(|| format!("branch: {}", quote(&branch_label(root))));
    let day_line = format!("day: {day}");
    let new_line = writer_line(at, target, event, by, details);
    let mut events = parts.events.clone();
    events.push(&new_line);
    write_atomic(&path, &render_writer(&branch_line, &day_line, &events))?;
    Ok(rel(&path, root))
}

// ---------------------------------------------------------------- flush

/// What one `joy log flush` did.
#[derive(Debug, Default)]
pub struct FlushReport {
    /// Per flushed day: the new flush file (relative), its event count
    /// and how many input files it replaced.
    pub flushed: Vec<(String, usize, usize)>,
}

fn previous_block(previous: &[(String, String)]) -> String {
    if previous.is_empty() {
        return "previous: []\n".to_string();
    }
    let mut s = "previous:\n".to_string();
    for (file, sum) in previous {
        s.push_str(&format!(
            "- {{ file: {}, checksum: {} }}\n",
            quote(file),
            quote(sum)
        ));
    }
    s
}

/// One source of a flush file: the writer, its branch, its event count
/// and the checksum of its lines as the writer file held them.
struct Source {
    w: String,
    branch: String,
    events: usize,
    checksum: String,
}

/// Render a flush file. Its content is a function of its inputs alone:
/// two lines of development that flush the same files arrive at the
/// same bytes and the same name.
fn render_flush(
    day: &str,
    previous: &[(String, String)],
    sources: &[Source],
    lines: &[Line],
) -> String {
    let day_line = format!("day: {day}");
    let rendered: Vec<String> = lines.iter().map(flush_line).collect();
    let (by, at) = lines
        .last()
        .map(|l| (l.by.clone(), l.at.clone()))
        .unwrap_or_default();
    let mut out = format!("{day_line}\n{}sources:\n", previous_block(previous));
    for s in sources {
        out.push_str(&format!(
            "- {{ w: {}, branch: {}, events: {}, checksum: {} }}\n",
            quote(&s.w),
            quote(&s.branch),
            s.events,
            quote(&s.checksum)
        ));
    }
    out.push_str(&format!(
        "checksum: {{ value: {}, by: {}, at: {} }}\nevents:\n",
        quote(&flush_checksum(&day_line, &rendered)),
        quote(&by),
        quote(&at)
    ));
    for r in rendered {
        out.push_str(&r);
        out.push('\n');
    }
    out
}

fn flush_name(day: &str, text: &str) -> String {
    format!("{day}-{}.yaml", &sha256_hex(text.as_bytes())[..8])
}

/// The flush files of the nearest day before `day` that has any, with
/// their checksums: what a new flush file of `day` names as `previous`.
fn previous_of(
    day: &str,
    all: &BTreeMap<String, DayFiles>,
) -> Result<Vec<(String, String)>, JoyError> {
    let Some((_, files)) = all
        .range(..day.to_string())
        .rev()
        .find(|(_, f)| !f.flushes.is_empty())
    else {
        return Ok(Vec::new());
    };
    files
        .flushes
        .iter()
        .map(|p| {
            let bytes = fs::read(p).map_err(|e| JoyError::ReadFile {
                path: p.clone(),
                source: e,
            })?;
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            Ok((stem, format!("sha256:{}", sha256_hex(&bytes))))
        })
        .collect()
}

/// Build the flush file of one day from its writer files and its old
/// `.log` file. Returns its name, its text and the inputs it replaces.
fn fold_day(
    day: &str,
    files: &DayFiles,
    previous: &[(String, String)],
) -> Result<Option<(String, String, Vec<PathBuf>)>, JoyError> {
    let mut lines = Vec::new();
    let mut sources = Vec::new();
    let mut inputs = Vec::new();
    if let Some(p) = &files.legacy {
        let bytes = fs::read(p).map_err(|e| JoyError::ReadFile {
            path: p.clone(),
            source: e,
        })?;
        let legacy = legacy_lines(day, p)?;
        sources.push(Source {
            w: LEGACY_WRITER.to_string(),
            branch: String::new(),
            events: legacy.len(),
            checksum: format!("sha256:{}", sha256_hex(&bytes)),
        });
        lines.extend(legacy);
        inputs.push(p.clone());
    }
    for p in &files.writers {
        let text = read(p)?;
        let parts = split(&text);
        let branch_line = header_value(&parts.header, "branch")
            .map(|v| format!("branch: {v}"))
            .unwrap_or_else(|| "branch: \"\"".to_string());
        let w = p
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        sources.push(Source {
            w: w.clone(),
            branch: unquote(branch_line.trim_start_matches("branch: ")),
            events: parts.events.len(),
            checksum: writer_checksum(&branch_line, &format!("day: {day}"), &parts.events),
        });
        lines.extend(writer_lines(day, p)?);
        inputs.push(p.clone());
    }
    if inputs.is_empty() {
        return Ok(None);
    }
    sources.sort_by(|a, b| a.w.cmp(&b.w));
    lines.sort_by(|a, b| (&a.at, &a.w, a.n).cmp(&(&b.at, &b.w, b.n)));
    let text = render_flush(day, previous, &sources, &lines);
    Ok(Some((flush_name(day, &text), text, inputs)))
}

/// Fold every closed UTC day (before `today`) into a flush file, oldest
/// day first so each new file can name the one before it.
pub fn flush(root: &Path, today: &str) -> Result<FlushReport, JoyError> {
    let mut report = FlushReport::default();
    let mut all = days(root)?;
    let dir = log_dir(root);
    let open: Vec<String> = all
        .iter()
        .filter(|(d, f)| d.as_str() < today && (f.legacy.is_some() || !f.writers.is_empty()))
        .map(|(d, _)| d.clone())
        .collect();
    for day in open {
        let previous = previous_of(&day, &all)?;
        let files = all.get(&day).cloned().unwrap_or_default();
        let Some((name, text, inputs)) = fold_day(&day, &files, &previous)? else {
            continue;
        };
        let target = dir.join(&name);
        fs::write(&target, &text).map_err(|e| JoyError::WriteFile {
            path: target.clone(),
            source: e,
        })?;
        let mut staged = vec![rel(&target, root)];
        for p in &inputs {
            fs::remove_file(p).map_err(|e| JoyError::WriteFile {
                path: p.clone(),
                source: e,
            })?;
            staged.push(rel(p, root));
        }
        let _ = fs::remove_dir(dir.join(&day));
        let refs: Vec<&str> = staged.iter().map(String::as_str).collect();
        crate::git_ops::auto_git_add(root, &refs);
        let events = split(&text).events.len();
        report
            .flushed
            .push((rel(&target, root), events, inputs.len()));
        let entry = all.entry(day.clone()).or_default();
        entry.legacy = None;
        entry.writers.clear();
        if !entry.flushes.contains(&target) {
            entry.flushes.push(target);
            entry.flushes.sort();
        }
    }
    Ok(report)
}

/// Write a flush file for `day` from events that never had a writer
/// file (the item migration's). Deterministic like every flush file.
pub fn write_synthetic_flush(
    root: &Path,
    day: &str,
    w: &str,
    events: &[(String, String, String, String)],
) -> Result<String, JoyError> {
    let all = days(root)?;
    let previous = previous_of(day, &all)?;
    let day_line = format!("day: {day}");
    let mut lines: Vec<Line> = events
        .iter()
        .enumerate()
        .map(|(i, (at, target, event, by))| Line {
            day: day.to_string(),
            w: w.to_string(),
            n: i as u32 + 1,
            at: at.clone(),
            target: target.clone(),
            event: event.clone(),
            by: by.clone(),
            details: None,
        })
        .collect();
    let raw: Vec<String> = lines
        .iter()
        .map(|l| writer_line(&l.at, &l.target, &l.event, &l.by, None))
        .collect();
    let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
    let source = Source {
        w: w.to_string(),
        branch: String::new(),
        events: lines.len(),
        checksum: writer_checksum("branch: \"\"", &day_line, &refs),
    };
    lines.sort_by(|a, b| (&a.at, &a.w, a.n).cmp(&(&b.at, &b.w, b.n)));
    let text = render_flush(day, &previous, &[source], &lines);
    let path = log_dir(root).join(flush_name(day, &text));
    fs::create_dir_all(log_dir(root)).map_err(|e| JoyError::CreateDir {
        path: log_dir(root),
        source: e,
    })?;
    fs::write(&path, &text).map_err(|e| JoyError::WriteFile {
        path: path.clone(),
        source: e,
    })?;
    let r = rel(&path, root);
    crate::git_ops::auto_git_add(root, &[&r]);
    Ok(r)
}

// ---------------------------------------------------------------- verify

/// What `joy log verify` found wrong in one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub file: String,
    pub what: String,
}

/// The writer lines a flush file holds for source `w`, as the writer
/// file held them: the flush line without its `w` and `n`.
fn writer_line_of(line: &Line) -> String {
    writer_line(
        &line.at,
        &line.target,
        &line.event,
        &line.by,
        line.details.as_deref(),
    )
}

/// Check everything the files themselves can prove: every checksum, every
/// source of a flush file, every `previous` link, the name of every flush
/// file, and that one event never stands with two contents.
pub fn verify(root: &Path) -> Result<Vec<Problem>, JoyError> {
    let mut problems = Vec::new();
    let all = days(root)?;
    let mut seen: BTreeMap<(String, String, u32), Line> = BTreeMap::new();
    let mut flush_sums: BTreeMap<String, String> = BTreeMap::new();
    for files in all.values() {
        for p in &files.flushes {
            let bytes = fs::read(p).map_err(|e| JoyError::ReadFile {
                path: p.clone(),
                source: e,
            })?;
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            flush_sums.insert(stem, format!("sha256:{}", sha256_hex(&bytes)));
        }
    }
    let mut note = |file: &Path, what: String| {
        problems.push(Problem {
            file: rel(file, root),
            what,
        })
    };
    for (day, files) in &all {
        for p in &files.writers {
            let text = read(p)?;
            let parts = split(&text);
            let branch_line = header_value(&parts.header, "branch")
                .map(|v| format!("branch: {v}"))
                .unwrap_or_default();
            let day_line = format!("day: {day}");
            let want = writer_checksum(&branch_line, &day_line, &parts.events);
            let has = header_value(&parts.header, "checksum").unwrap_or_default();
            if !has.contains(&want) {
                note(p, "checksum does not match its lines".to_string());
            }
            if header_value(&parts.header, "day") != Some(day.as_str()) {
                note(p, "day does not match its directory".to_string());
            }
        }
        for p in &files.flushes {
            let text = read(p)?;
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if flush_name(day, &text) != name {
                note(p, "name does not match its content".to_string());
            }
            let parts = split(&text);
            let day_line = format!("day: {day}");
            let events: Vec<String> = parts.events.iter().map(|s| s.to_string()).collect();
            let want = flush_checksum(&day_line, &events);
            let has = header_value(&parts.header, "checksum").unwrap_or_default();
            if !has.contains(&want) {
                note(p, "checksum does not match its lines".to_string());
            }
            let lines = flush_lines(day, p)?;
            // sources: each writer's lines give back the writer's checksum
            let mut in_sources = false;
            let mut in_previous = false;
            for h in &parts.header {
                if *h == "sources:" {
                    in_sources = true;
                    in_previous = false;
                    continue;
                }
                if *h == "previous:" {
                    in_previous = true;
                    in_sources = false;
                    continue;
                }
                if !h.starts_with("- ") {
                    in_sources = false;
                    in_previous = false;
                    continue;
                }
                let Some(f) = parse_fields(h) else { continue };
                if in_previous {
                    let file = field(&f, "file").unwrap_or_default();
                    let sum = field(&f, "checksum").unwrap_or_default();
                    match flush_sums.get(file) {
                        None => note(p, format!("previous {file} is missing")),
                        Some(s) if s != sum => note(p, format!("previous {file} has changed")),
                        _ => {}
                    }
                }
                if in_sources {
                    let w = field(&f, "w").unwrap_or_default();
                    if w == LEGACY_WRITER {
                        continue; // the old file is gone; its sum cannot be redone
                    }
                    let branch = field(&f, "branch").unwrap_or_default();
                    let mut of_w: Vec<&Line> = lines.iter().filter(|l| l.w == w).collect();
                    of_w.sort_by_key(|l| l.n);
                    let raw: Vec<String> = of_w.iter().map(|l| writer_line_of(l)).collect();
                    let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
                    let sum =
                        writer_checksum(&format!("branch: {}", quote(branch)), &day_line, &refs);
                    if Some(sum.as_str()) != field(&f, "checksum") {
                        note(p, format!("the lines of {w} do not match their source"));
                    }
                }
            }
        }
        let mut lines = Vec::new();
        for p in &files.flushes {
            lines.extend(flush_lines(day, p)?.into_iter().map(|l| (p.clone(), l)));
        }
        if let Some(p) = &files.legacy {
            lines.extend(legacy_lines(day, p)?.into_iter().map(|l| (p.clone(), l)));
        }
        for p in &files.writers {
            lines.extend(writer_lines(day, p)?.into_iter().map(|l| (p.clone(), l)));
        }
        for (p, l) in lines {
            match seen.get(&l.key()) {
                Some(other) if *other != l => note(
                    &p,
                    format!("event {}:{} stands twice with two contents", l.w, l.n),
                ),
                Some(_) => {}
                None => {
                    seen.insert(l.key(), l);
                }
            }
        }
    }
    Ok(problems)
}

// ---------------------------------------------------------------- reseal

/// After the files were rewritten from outside (the open / anonymous
/// switch replaces member identities in them), give every checksum,
/// every flush file name and every `previous` link back its truth.
/// Flush files are renamed oldest day first, so a link always points at
/// a file that is already final.
pub fn reseal(root: &Path) -> Result<Vec<String>, JoyError> {
    let mut changed = Vec::new();
    let all = days(root)?;
    let mut renamed: BTreeMap<String, String> = BTreeMap::new();
    let mut sums: BTreeMap<String, String> = BTreeMap::new();
    for (day, files) in &all {
        for p in &files.writers {
            let text = read(p)?;
            let parts = split(&text);
            let branch_line = header_value(&parts.header, "branch")
                .map(|v| format!("branch: {v}"))
                .unwrap_or_else(|| "branch: \"\"".to_string());
            let new = render_writer(&branch_line, &format!("day: {day}"), &parts.events);
            if new != text {
                write_atomic(p, &new)?;
                changed.push(rel(p, root));
            }
        }
        for p in &files.flushes {
            let text = read(p)?;
            let lines = flush_lines(day, p)?;
            let parts = split(&text);
            // previous: the new names and sums of the files it named
            let mut previous = Vec::new();
            let mut sources = Vec::new();
            let mut section = "";
            for h in &parts.header {
                match *h {
                    "previous:" | "sources:" => {
                        section = h;
                        continue;
                    }
                    _ if !h.starts_with("- ") => {
                        section = "";
                        continue;
                    }
                    _ => {}
                }
                let Some(f) = parse_fields(h) else { continue };
                if section == "previous:" {
                    let file = field(&f, "file").unwrap_or_default().to_string();
                    let file = renamed.get(&file).cloned().unwrap_or(file);
                    let sum = sums
                        .get(&file)
                        .cloned()
                        .unwrap_or_else(|| field(&f, "checksum").unwrap_or_default().to_string());
                    previous.push((file, sum));
                } else if section == "sources:" {
                    let w = field(&f, "w").unwrap_or_default().to_string();
                    let branch = field(&f, "branch").unwrap_or_default().to_string();
                    let checksum = if w == LEGACY_WRITER {
                        field(&f, "checksum").unwrap_or_default().to_string()
                    } else {
                        let mut of_w: Vec<&Line> = lines.iter().filter(|l| l.w == w).collect();
                        of_w.sort_by_key(|l| l.n);
                        let raw: Vec<String> = of_w.iter().map(|l| writer_line_of(l)).collect();
                        let refs: Vec<&str> = raw.iter().map(String::as_str).collect();
                        writer_checksum(
                            &format!("branch: {}", quote(&branch)),
                            &format!("day: {day}"),
                            &refs,
                        )
                    };
                    sources.push(Source {
                        w,
                        branch,
                        events: field(&f, "events")
                            .and_then(|e| e.parse().ok())
                            .unwrap_or(0),
                        checksum,
                    });
                }
            }
            let new = render_flush(day, &previous, &sources, &lines);
            let name = flush_name(day, &new);
            let old_stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let new_stem = name.trim_end_matches(".yaml").to_string();
            sums.insert(
                new_stem.clone(),
                format!("sha256:{}", sha256_hex(new.as_bytes())),
            );
            if new != text || old_stem != new_stem {
                let target = log_dir(root).join(&name);
                fs::write(&target, &new).map_err(|e| JoyError::WriteFile {
                    path: target.clone(),
                    source: e,
                })?;
                if target != *p {
                    fs::remove_file(p).map_err(|e| JoyError::WriteFile {
                        path: p.clone(),
                        source: e,
                    })?;
                    changed.push(rel(p, root));
                }
                changed.push(rel(&target, root));
                renamed.insert(old_stem, new_stem);
            }
        }
    }
    Ok(changed)
}

// ---------------------------------------------------------------- merge

/// Whether `path` (relative, forward slashes) is a writer file.
pub fn is_writer_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(".joy/logs/") else {
        return false;
    };
    let mut parts = rest.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(day), Some(file), None)
            if is_day(day) && file.strip_suffix(".yaml").is_some_and(is_writer_stem)
    )
}

/// Whether `path` is a flush file.
pub fn is_flush_path(path: &str) -> bool {
    path.strip_prefix(".joy/logs/")
        .and_then(|f| f.strip_suffix(".yaml"))
        .is_some_and(|s| {
            s.len() == 19 && is_day(&s[..10]) && &s[10..11] == "-" && is_hex8(&s[11..])
        })
}

/// The merge of two versions of one writer file. One writer appends to
/// a file, so mostly one side is the other plus lines: the longer side
/// stands. Otherwise (a cherry-pick, a revert, a hand edit) the lines of
/// both sides are united, sorted by time, each once, and the checksum is
/// computed again.
pub fn merge_writer_file(ours: &str, theirs: &str) -> String {
    let (o, t) = (split(ours), split(theirs));
    if t.events.starts_with(&o.events) && o.header.iter().take(2).eq(t.header.iter().take(2)) {
        return theirs.to_string();
    }
    if o.events.starts_with(&t.events) && o.header.iter().take(2).eq(t.header.iter().take(2)) {
        return ours.to_string();
    }
    let header = if o.header.len() >= 2 {
        &o.header
    } else {
        &t.header
    };
    let branch_line = header
        .iter()
        .find(|l| l.starts_with("branch: "))
        .copied()
        .unwrap_or("branch: \"\"");
    let day_line = header
        .iter()
        .find(|l| l.starts_with("day: "))
        .copied()
        .unwrap_or("day: ");
    let mut all: Vec<&str> = o.events.iter().chain(t.events.iter()).copied().collect();
    let at = |l: &str| {
        parse_fields(l)
            .and_then(|f| field(&f, "at").map(String::from))
            .unwrap_or_default()
    };
    all.sort_by(|a, b| (at(a), *a).cmp(&(at(b), *b)));
    all.dedup();
    render_writer(branch_line, day_line, &all)
}

/// Whether a log target names the item `id`: the same id, or one of the
/// two the short form of the other.
pub fn names_item(target: &str, id: &str) -> bool {
    let continues = |long: &str, short: &str| {
        long.len() > short.len() && long.starts_with(short) && long.as_bytes()[short.len()] == b'-'
    };
    target == id || continues(target, id) || continues(id, target)
}

/// The time of the newest event about item `id` in the log as the tree of
/// a commit holds it: what the merge driver compares when both sides
/// changed one field of the item differently (JOY-02FF-73).
pub fn newest_event_in_tree(
    repo: &git2::Repository,
    tree: &git2::Tree<'_>,
    id: &str,
) -> Option<String> {
    let logs = tree
        .get_path(Path::new(".joy/logs"))
        .ok()?
        .to_object(repo)
        .ok()?
        .peel_to_tree()
        .ok()?;
    let mut newest: Option<String> = None;
    let mut consider = |at: String| {
        if newest.as_ref().is_none_or(|n| at > *n) {
            newest = Some(at);
        }
    };
    let _ = logs.walk(git2::TreeWalkMode::PreOrder, |dir, entry| {
        let Ok(name) = entry.name() else {
            return git2::TreeWalkResult::Ok;
        };
        let Ok(blob) = entry.to_object(repo).and_then(|o| o.peel_to_blob()) else {
            return git2::TreeWalkResult::Ok;
        };
        let text = String::from_utf8_lossy(blob.content());
        if name.ends_with(".log") && dir.is_empty() {
            for l in text.lines() {
                if let Some(e) = super::parse_log_line(l) {
                    if names_item(&e.target, id) {
                        consider(e.timestamp);
                    }
                }
            }
        } else if name.ends_with(".yaml") {
            for l in split(&text).events {
                if let Some(f) = parse_fields(l) {
                    if field(&f, "target").is_some_and(|t| names_item(t, id)) {
                        if let Some(at) = field(&f, "at") {
                            consider(at.to_string());
                        }
                    }
                }
            }
        }
        git2::TreeWalkResult::Ok
    });
    newest
}

/// How many days before `day` (a UTC date, exclusive) still have files
/// a flush would fold: writer files or an old `.log` file.
pub fn open_days_before(root: &Path, day: &str) -> Result<usize, JoyError> {
    Ok(days(root)?
        .iter()
        .filter(|(d, f)| d.as_str() < day && (f.legacy.is_some() || !f.writers.is_empty()))
        .count())
}

/// [`newest_event_in_tree`] for a revision named as git names it (the
/// merge driver's `%X` / `%Y`), in the repository that holds `dir`.
pub fn newest_event_at_rev(dir: &Path, rev: &str, id: &str) -> Option<String> {
    if rev.is_empty() {
        return None;
    }
    let repo = git2::Repository::discover(dir).ok()?;
    let tree = repo.revparse_single(rev).ok()?.peel_to_tree().ok()?;
    newest_event_in_tree(&repo, &tree, id)
}

#[cfg(test)]
mod tests;
