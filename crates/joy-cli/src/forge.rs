// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Releases on the server a project's remote is on. The plugins know the
//! servers: the project's `forge:` or the remotes say which one answers, and one
//! whose server has no releases leaves publish with its tag.

use std::io::{IsTerminal, Write};
use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};

use joy_core::plugins::remote::{self, Asking, Release, RemotePlugin};
use joy_core::plugins::Error;
use joy_core::vcs;

use crate::JOY;

pub trait ForgeRelease {
    /// Create a release on the forge. Returns the release URL if available.
    fn create_release(
        &self,
        root: &Path,
        tag: &str,
        title: &str,
        notes: &str,
    ) -> Result<Option<String>>;
}

struct PluginForge {
    plugin: Arc<dyn RemotePlugin>,
}

impl ForgeRelease for PluginForge {
    fn create_release(
        &self,
        root: &Path,
        tag: &str,
        title: &str,
        notes: &str,
    ) -> Result<Option<String>> {
        let id = self.plugin.id();
        let asking = Asking::in_project(root);
        let remotes = default_remote_first(root);
        let (_, url) = remote::responsible(Some(id), &remotes, &asking)
            .ok_or_else(|| anyhow!("no git remote is configured to publish the release to"))?;
        let release = Release {
            tag: tag.to_string(),
            title: title.to_string(),
            notes: notes.to_string(),
        };
        match self.plugin.publish_release(&url, &release, &asking) {
            Ok(page) => Ok(page),
            Err(Error::Unavailable(why)) => {
                eprintln!("warning: {why}");
                eprintln!("  = note: falling back to git tag only (no forge release)");
                Ok(None)
            }
            Err(error) => {
                let help = match error {
                    Error::NeedsSignIn(_) => crate::contact_report::sign_in_line(&url, &asking),
                    Error::NotAllowed(_) => format!("run `{JOY} plugins enable {id}`"),
                    _ => "set `forge: none` to publish without a forge release".to_string(),
                };
                Err(anyhow!(
                    "{error}\n  = note: state {}\n  = help: {help}",
                    error.state()
                ))
            }
        }
    }
}

fn default_remote_first(root: &Path) -> Vec<(String, String)> {
    let git = vcs::default_vcs();
    let mut remotes = git.all_remotes(root).unwrap_or_default();
    if let Ok(default) = git.default_remote(root) {
        remotes.sort_by_key(|(name, _)| *name != default);
    }
    remotes
}

/// No-op forge for `forge: none` or explicit skip.
struct NoForge;

impl ForgeRelease for NoForge {
    fn create_release(
        &self,
        _root: &Path,
        _tag: &str,
        _title: &str,
        _notes: &str,
    ) -> Result<Option<String>> {
        Ok(None)
    }
}

/// The values `--forge` and `forge:` accept. Whether a server has releases is
/// the plugin's answer at release time.
pub fn supported_forges(asking: &Asking) -> Vec<String> {
    remote::all(asking)
        .iter()
        .map(|plugin| plugin.id().to_string())
        .collect()
}

/// Outcome of [`resolve`]: the forge plus a note on how it was chosen
/// (auto-detected, override, ...); empty when the source is explicit (`forge:`
/// or `--forge`).
pub struct Resolution {
    pub forge: Box<dyn ForgeRelease>,
    pub note: Option<String>,
}

/// Resolve which forge to use for a release. Precedence: 1. `flag_value`
/// (`--forge`); 2. `project_forge` (project.yaml `forge:`); 3. ask the
/// plugins which of the git remotes they handle. "none" at any layer
/// skips the release. If several plugins handle remotes: prompt on a TTY, hard
/// error otherwise so CI fails loudly.
pub fn resolve(
    root: &Path,
    project_forge: Option<&str>,
    flag_value: Option<&str>,
) -> Result<Resolution> {
    let asking = Asking::in_project(root);
    if let Some(value) = flag_value {
        return Ok(Resolution {
            forge: from_value(value, "--forge", &asking)?,
            note: None,
        });
    }
    if let Some(value) = project_forge {
        return Ok(Resolution {
            forge: from_project_value(value, &asking),
            note: None,
        });
    }
    auto_detect(root, &asking)
}

/// Lenient counterpart to [`from_value`] for project.yaml values: one that
/// names no plugin prints a warning and falls back to NoForge, so
/// `joy release publish` still pushes the tag. `from_value` is strict, for CLI
/// inputs.
fn from_project_value(value: &str, asking: &Asking) -> Box<dyn ForgeRelease> {
    if value == "none" {
        return Box::new(NoForge);
    }
    match remote::by_id(value, asking) {
        Some(plugin) => Box::new(PluginForge { plugin }),
        None => {
            match remote::refused_by_id(value, asking) {
                Some(plugin) => {
                    let refused = Error::refused(plugin.display(), plugin.id());
                    eprintln!("warning: {refused}");
                }
                None => eprintln!("warning: forge '{value}' from project.yaml names no plugin"),
            }
            eprintln!("  = note: falling back to git tag only (no forge release)");
            Box::new(NoForge)
        }
    }
}

/// Build a backend from an explicit config string. `source` names where
/// the value came from so validation errors are actionable.
fn from_value(value: &str, source: &str, asking: &Asking) -> Result<Box<dyn ForgeRelease>> {
    if value == "none" {
        return Ok(Box::new(NoForge));
    }
    if let Some(plugin) = remote::refused_by_id(value, asking) {
        return Err(Error::refused(plugin.display(), plugin.id()).into());
    }
    match remote::by_id(value, asking) {
        Some(plugin) => Ok(Box::new(PluginForge { plugin })),
        None => bail!(
            "unsupported forge '{value}' from {source}\n  \
             = help: supported values are: {}, none",
            supported_forges(asking).join(", ")
        ),
    }
}

fn auto_detect(root: &Path, asking: &Asking) -> Result<Resolution> {
    let remotes = vcs::default_vcs().all_remotes(root).unwrap_or_default();

    let mut claimed: Vec<Claim> = Vec::new();
    for plugin in remote::all(asking) {
        let mut remotes = remotes.iter();
        let handled = remotes
            .find(|(_, url)| plugin.handles(&vcs::ssh_config::dialled_url(url), asking))
            .map(|(name, _)| name.clone());
        claimed.extend(handled.map(|name| (name, plugin)));
    }

    match claimed.len() {
        0 => {
            let remote_summary = if remotes.is_empty() {
                "no git remotes are configured".to_string()
            } else {
                let list = remotes
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("configured remotes: {list}")
            };
            // The server named is the one of the remote joy contacts (`origin`
            // or the first configured), not of `remotes[0]`.
            let remote = crate::contact_report::remote_of_checkout(root);
            bail!(
                "no supported forge detected from git remotes ({remote_summary})\n  \
                 = help: add a remote on a supported host ({}), pass --forge <value>, \
                 {}, or set `forge: none` with `joy project set forge none` to publish \
                 without a forge release",
                supported_forges(asking).join(", "),
                crate::contact_report::sign_in_line(&remote, asking)
            )
        }
        1 => {
            let (remote, plugin) = &claimed[0];
            Ok(Resolution {
                forge: Box::new(PluginForge {
                    plugin: plugin.clone(),
                }),
                note: Some(format!(
                    "auto-detected forge '{}' from remote '{remote}'",
                    plugin.id()
                )),
            })
        }
        _ => pick_interactive(&claimed),
    }
}

/// A remote's name and the plugin that handles it.
type Claim = (String, Arc<dyn RemotePlugin>);

fn pick_interactive(choices: &[Claim]) -> Result<Resolution> {
    if !std::io::stdin().is_terminal() {
        let labels: Vec<String> = choices
            .iter()
            .map(|(remote, plugin)| format!("{} (remote '{remote}')", plugin.id()))
            .collect();
        bail!(
            "multiple supported forges detected: {}\n  \
             = help: pass --forge <value> or set `forge:` in project.yaml to disambiguate",
            labels.join(", ")
        );
    }

    println!("Multiple supported forges detected. Pick one:");
    for (i, (remote, plugin)) in choices.iter().enumerate() {
        println!("  [{}] {} (remote '{remote}')", i + 1, plugin.id());
    }
    print!("Choose [1-{}]: ", choices.len());
    std::io::stdout().flush().ok();

    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    let idx: usize = input
        .trim()
        .parse()
        .map_err(|_| anyhow!("invalid selection: {}", input.trim()))?;
    if idx == 0 || idx > choices.len() {
        bail!("selection {idx} out of range");
    }

    let (remote, plugin) = &choices[idx - 1];
    Ok(Resolution {
        forge: Box::new(PluginForge {
            plugin: plugin.clone(),
        }),
        note: Some(format!(
            "using forge '{}' from remote '{remote}'",
            plugin.id()
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_value_accepts_none() {
        let forge = from_value("none", "test", &Asking::rootless()).unwrap();
        let result = forge
            .create_release(Path::new("."), "v0.1.0", "test", "notes")
            .unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn from_value_rejects_typo() {
        match from_value("guthub", "--forge", &Asking::rootless()) {
            Ok(_) => panic!("expected an error for typo"),
            Err(e) => {
                let msg = e.to_string();
                assert!(msg.contains("--forge"));
                assert!(msg.contains("supported values"));
            }
        }
    }

    #[test]
    fn resolve_flag_beats_project_and_detection() {
        // Pass an explicit "none" via flag; project value and any
        // remote configuration must be ignored.
        let res = resolve(Path::new("."), Some("github"), Some("none")).unwrap();
        assert!(res.note.is_none());
        let out = res
            .forge
            .create_release(Path::new("."), "v0.1.0", "t", "n")
            .unwrap();
        assert!(out.is_none(), "explicit --forge none must short-circuit");
    }

    #[test]
    fn resolve_project_value_used_when_no_flag() {
        let res = resolve(Path::new("."), Some("none"), None).unwrap();
        assert!(res.note.is_none());
        let out = res
            .forge
            .create_release(Path::new("."), "v0.1.0", "t", "n")
            .unwrap();
        assert!(out.is_none());
    }

    #[test]
    fn from_project_value_is_lenient_about_unknown() {
        // Legacy / forward-looking values in project.yaml must not
        // hard-fail joy release publish; they downgrade to NoForge.
        let forge = from_project_value("sourcehut", &Asking::rootless());
        let out = forge
            .create_release(Path::new("."), "v0.1.0", "t", "n")
            .unwrap();
        assert!(out.is_none());
    }
}
