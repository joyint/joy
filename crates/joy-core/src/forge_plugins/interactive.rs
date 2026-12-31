// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The verbs that need a person at the machine: `login`, `logout` and the token
//! paste.
//!
//! They live in their own module, compiled out of builds that must not perform
//! them: `interactive = []` in joy-core's manifest marks it `#[cfg(feature =
//! "interactive")]`, and a CI guard keeps the platform's manifest from enabling
//! it. The platform sets `Background` everywhere.
//!
//! - **No silent call path.** [`login`] takes a progress sink and a cancel
//!   token and has no argument free wrapper and no default sink: a fifteen
//!   minute browser flow cannot start by accident.
//! - **Runtime refusal.** A delegated agent has `joy forge login` on its PATH.
//!   [`login`] refuses on a `Background` or `Delegated` host before spawning
//!   anything. The connector refuses the same call for itself.

use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;

use super::{
    run_stream, timeout_for, CallContext, CancelToken, EventSink, ForgePluginSpec, ForgeToken,
    Noted, PluginError, ResolvedPlugin, StreamBounds, Target,
};
use crate::host::HostKind;

/// The word list of `--for`, defined beside the read verbs because `token`
/// takes the same flag and exists in every build.
pub use super::Access;

/// The sentence for a host that has no person at it. It names
/// the headless door, because refusing without one would leave a CI
/// runner with nothing to do.
pub const NO_PERSON_HERE: &str =
    "joy forge login needs a person at this machine; this process runs under a delegation \
     session. Sign in on the machine that owns the session, or store a token there with \
     joy forge login --token-stdin";

/// What a finished `login` reported (the `result` event).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LoginOutcome {
    pub known: bool,
    #[serde(default)]
    pub login: Option<String>,
    #[serde(default)]
    pub user_id: Option<String>,
    #[serde(default)]
    pub emails: Vec<String>,
    #[serde(default)]
    pub scopes: Option<String>,
    /// `keychain` or `file`: which store took the token.
    #[serde(default)]
    pub stored: Option<String>,
    /// How the credential was obtained, where the connector says so (`device`,
    /// `pkce`, `token`); `None` means the connector named none. Joy never
    /// guesses.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LogoutOutcome {
    #[serde(default)]
    pub removed: bool,
    #[serde(default)]
    pub revoked: bool,
    /// Where the credential was: `keychain`, `file`, `gh`, `glab` or
    /// `tea`.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub login: Option<String>,
    /// The foreign command that removes a foreign credential, because
    /// joy never removes one itself.
    #[serde(default)]
    pub command: Option<String>,
    /// `busy` where another joy process is writing this credential:
    /// `logout` writes, so it takes the refresh lock and never
    /// deletes an entry beside a refresh.
    #[serde(default)]
    pub reason: Option<String>,
    /// The logins this host holds, when there are several of joy's own
    /// and the call named none. Nothing is removed then, and the caller
    /// asks which one.
    #[serde(default)]
    pub logins: Vec<String>,
    /// Why nothing was removed, where the connector wrote a sentence.
    #[serde(default)]
    pub message: Option<String>,
}

/// Sign in to a forge. A progress sink and a cancel token are mandatory; every
/// event reaches `progress` while the connector polls, so the caller can show
/// the verification code and cancel. The connector never opens a browser; the
/// caller decides what to do with the `verification` event.
pub fn login(
    spec: &ResolvedPlugin,
    target: &Target,
    access: Access,
    progress: &mut dyn EventSink,
    cancel: &CancelToken,
    ctx: &CallContext,
) -> Result<LoginOutcome, PluginError> {
    if matches!(ctx.host_kind, HostKind::Background | HostKind::Delegated) {
        return Err(PluginError::Failed {
            display: spec.display,
            path: spec.resolved_path.clone(),
            verb: "login".to_string(),
            exit_code: None,
            stderr: NO_PERSON_HERE.to_string(),
        });
    }
    // A protocol 1 connector answers no sign in verb, and streaming into one
    // would spend the login's whole deadline on a clap usage error. The refusal
    // names the file and the `rm` line instead.
    super::refuse_outdated(spec, "login", Some(target))?;
    let args = super::call_args(
        spec,
        "login",
        Some(target),
        &["--for", access.as_str()],
        ctx,
    );
    let outcome = run_stream(
        spec,
        &args,
        &ctx.env(),
        progress,
        cancel,
        StreamBounds::for_verb("login"),
        ctx.root(),
    );
    // whatever the sign in did, an answer from before it may name the
    // wrong account now
    super::forget_reused_answers();
    if let Some(error) = outcome.spawn_error {
        return Err(PluginError::Spawn {
            display: spec.display,
            path: spec.resolved_path.clone(),
            error,
        });
    }
    // The last event that parsed is the `result` or `error` of the stream. It
    // is read BEFORE the deadline is reported: a connector that said its last
    // word and then was slow to exit has answered.
    let last = outcome.stdout_json;
    let event = last
        .as_ref()
        .and_then(|last| last.get("event"))
        .and_then(|event| event.as_str())
        .unwrap_or_default();
    let refused = |last: &serde_json::Value| PluginError::Failed {
        display: spec.display,
        path: spec.resolved_path.clone(),
        verb: "login".to_string(),
        exit_code: outcome.exit_code,
        stderr: last
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("the sign in did not finish")
            .to_string(),
    };
    match (event, &last) {
        // A finished sign in is a finished sign in, whatever the call
        // did afterwards.
        ("result", Some(last)) => {
            return serde_json::from_value(last.clone()).map_err(|e| PluginError::Unparsable {
                display: spec.display,
                path: spec.resolved_path.clone(),
                verb: "login".to_string(),
                answer: e.to_string(),
            })
        }
        // And the connector's own reason beats joy's deadline: a
        // connector that said why it failed and then took a moment to
        // exit has answered.
        ("error", Some(last)) => return Err(refused(last)),
        _ => {}
    }
    if outcome.timed_out {
        return Err(PluginError::TimedOut {
            display: spec.display,
            path: spec.resolved_path.clone(),
            verb: "login".to_string(),
            timeout: StreamBounds::for_verb("login").total,
            stderr: outcome.stderr_text,
        });
    }
    // Neither a result nor an error, and the call was not stopped: the
    // connector ended without saying how it ended.
    let last = last.ok_or_else(|| PluginError::Unparsable {
        display: spec.display,
        path: spec.resolved_path.clone(),
        verb: "login".to_string(),
        answer: outcome.stdout_text.clone(),
    })?;
    Err(refused(&last))
}

/// Remove the credential the connector holds for a host, and revoke it
/// at the forge where the forge offers that.
pub fn logout(
    spec: &ForgePluginSpec,
    target: &Target,
    ctx: &CallContext,
) -> Result<LogoutOutcome, PluginError> {
    let answer = super::query(spec, "logout", Some(target), &[], ctx);
    super::forget_reused_answers();
    answer
}

/// Store ONE token the person pasted (`--token-stdin`). The token goes in on
/// the child's stdin, never as an argument, and is never logged: the answer
/// names the login, not the secret.
pub fn token_store(
    spec: &ResolvedPlugin,
    target: &Target,
    token: &str,
    ctx: &CallContext,
) -> Result<Noted<ForgeToken>, PluginError> {
    super::refuse_outdated(spec, "token-store", Some(target))?;
    let args = super::call_args(spec, "token-store", Some(target), &[], ctx);
    let ran = run_with_stdin(
        spec,
        &args,
        token,
        ctx.root(),
        &ctx.env(),
        timeout_for("token-store"),
    );
    super::forget_reused_answers();
    let (value, stderr) = ran?;
    let answer = serde_json::from_value(value).map_err(|e| PluginError::Unparsable {
        display: spec.display,
        path: spec.resolved_path.clone(),
        verb: "token-store".to_string(),
        answer: e.to_string(),
    })?;
    Ok(Noted {
        answer,
        note: super::note_of(&stderr),
    })
}

/// Run one verb with a secret on its stdin. Separate from `run_once`, which
/// closes stdin so a connector that would ask fails instead of waiting. The
/// stderr comes back beside the answer: a `token-store` that exits 0 can still
/// say that a keychain refused and the 0600 file was used.
fn run_with_stdin(
    spec: &ResolvedPlugin,
    args: &[String],
    stdin_text: &str,
    root: Option<&Path>,
    env: &[(String, String)],
    timeout: Duration,
) -> Result<(serde_json::Value, String), PluginError> {
    // the span every connector call carries (run_path); the token on
    // stdin never reaches it
    let span = tracing::info_span!(
        "forge.plugin",
        plugin = spec.id,
        verb = "token-store",
        outcome = tracing::field::Empty
    );
    let _s = span.enter();
    crate::host::warn_if_window_thread("forge connector");
    let answer = run_with_stdin_inner(spec, args, stdin_text, root, env, timeout);
    span.record(
        "outcome",
        match &answer {
            Ok(_) => "ok",
            Err(PluginError::TimedOut { .. }) => "timed_out",
            Err(PluginError::Spawn { .. }) => "not_started",
            Err(_) => "refused",
        },
    );
    answer
}

fn run_with_stdin_inner(
    spec: &ResolvedPlugin,
    args: &[String],
    stdin_text: &str,
    root: Option<&Path>,
    env: &[(String, String)],
    timeout: Duration,
) -> Result<(serde_json::Value, String), PluginError> {
    let mut command = joy_process::command(&spec.resolved_path);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(root) = root {
        command.current_dir(root);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    let mut child = command.spawn().map_err(|e| PluginError::Spawn {
        display: spec.display,
        path: spec.resolved_path.clone(),
        error: e.to_string(),
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        // A write that fails is a connector that closed stdin, which
        // the wait below reports with its own exit code; the secret is
        // not repeated into an error here.
        let _ = stdin.write_all(stdin_text.as_bytes());
        let _ = stdin.write_all(b"\n");
        let _ = stdin.flush();
    }
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PluginError::TimedOut {
                    display: spec.display,
                    path: spec.resolved_path.clone(),
                    verb: "token-store".to_string(),
                    timeout,
                    stderr: String::new(),
                });
            }
            Err(e) => {
                return Err(PluginError::Failed {
                    display: spec.display,
                    path: spec.resolved_path.clone(),
                    verb: "token-store".to_string(),
                    exit_code: None,
                    stderr: e.to_string(),
                })
            }
        }
    }
    let output = child.wait_with_output().map_err(|e| PluginError::Failed {
        display: spec.display,
        path: spec.resolved_path.clone(),
        verb: "token-store".to_string(),
        exit_code: None,
        stderr: e.to_string(),
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        return Err(PluginError::Failed {
            display: spec.display,
            path: spec.resolved_path.clone(),
            verb: "token-store".to_string(),
            exit_code: output.status.code(),
            stderr,
        });
    }
    let value: serde_json::Value =
        serde_json::from_str(stdout.trim()).map_err(|_| PluginError::Unparsable {
            display: spec.display,
            path: spec.resolved_path.clone(),
            verb: "token-store".to_string(),
            answer: stdout,
        })?;
    Ok((value, stderr))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_access_words_are_the_ones_the_connector_takes() {
        assert_eq!(Access::default().as_str(), "write");
        assert_eq!(Access::Create.as_str(), "create");
        assert_eq!(Access::Release.as_str(), "release");
        assert_eq!(Access::Read.as_str(), "read");
    }

    #[test]
    fn the_refusal_sentence_names_the_headless_door() {
        assert!(NO_PERSON_HERE.contains("--token-stdin"));
        assert!(NO_PERSON_HERE.contains("delegation session"));
    }

    #[test]
    fn a_protocol_1_connector_is_refused_before_it_is_started() {
        let stale = ResolvedPlugin {
            id: "github",
            display: "GitHub",
            binary_names: super::super::by_id("github").unwrap().binary_names,
            resolved_path: std::path::PathBuf::from("/nonexistent/joy-github"),
            found_in: super::super::FoundIn::Path,
            protocol: 1,
            plugin_version: None,
        };
        let target = Target::host("github.com");
        let ctx = super::super::CallContext::rootless().with_host_kind(HostKind::Interactive);
        let mut sink = |_: &serde_json::Value| {};
        let refused = login(
            &stale,
            &target,
            Access::Write,
            &mut sink,
            &CancelToken::new(),
            &ctx,
        )
        .expect_err("a protocol 1 connector cannot sign anybody in");
        assert!(
            matches!(refused, PluginError::Outdated { .. }),
            "{refused:?}"
        );
        assert_eq!(refused.state(), "plugin_outdated");
        assert!(refused.to_string().contains("rm /nonexistent/joy-github"));

        // `ForgeToken` carries a secret and has no `Debug`, so the
        // answer is matched rather than unwrapped.
        match token_store(&stale, &target, "ghp_x", &ctx) {
            Err(PluginError::Outdated { .. }) => {}
            Err(other) => panic!("nor can it store a token for anybody: {other:?}"),
            Ok(_) => panic!("a protocol 1 connector must not be asked to store a token"),
        }
    }
}
