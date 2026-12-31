// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Automatic git operations triggered by Joy file writes.
//! All operations are best-effort: failures print a warning but never
//! abort the Joy command.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::error::JoyError;
use crate::model::config::AutoGit;
use crate::model::project::Project;
use crate::store;
use crate::vcs::default_vcs;

pub fn auto_git_level() -> AutoGit {
    store::load_config().workflow.auto_git
}

/// Stage the given paths (relative to the project root) if auto-git >= Add;
/// errors are warnings. Paths matching `.gitignore` are skipped silently, so an
/// ignored write or stale index entry does not pollute the index or print git's
/// "paths are ignored" warning.
pub fn auto_git_add(root: &Path, paths: &[&str]) {
    let level = auto_git_level();
    if !level.should_add() || paths.is_empty() {
        return;
    }
    let kept = match default_vcs().add_unignored(root, paths) {
        Ok(kept) => kept,
        Err(e) => {
            eprintln!("Warning: auto-git add failed: {e}");
            return;
        }
    };
    remember_joy_paths(root, &kept);
}

/// The paths joy itself staged in this process, per project root.
/// [`auto_git_post_command`] commits only these, never a person's half staged
/// work. Process state: it records what THIS run did and must not outlive it.
static JOY_STAGED: OnceLock<Mutex<HashMap<PathBuf, BTreeSet<String>>>> = OnceLock::new();

fn joy_staged() -> &'static Mutex<HashMap<PathBuf, BTreeSet<String>>> {
    JOY_STAGED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Record paths joy staged in `root`, normalised the way an index entry
/// spells them (forward slashes, no leading `./`).
fn remember_joy_paths(root: &Path, paths: &[&str]) {
    let Ok(mut staged) = joy_staged().lock() else {
        return;
    };
    let entry = staged.entry(root.to_path_buf()).or_default();
    for path in paths {
        let path = path.replace('\\', "/");
        let path = path.trim_start_matches("./").trim_matches('/');
        if !path.is_empty() {
            entry.insert(path.to_string());
        }
    }
}

/// What the next commit in `root` may touch: joy's own directory plus every
/// path this run staged (SECURITY.md, `.gitignore`, `.gitattributes`, a bumped
/// version file). Taken out of the record, so a second command in the same
/// process does not re-commit it.
fn take_joy_paths(root: &Path) -> Vec<String> {
    let mut paths = BTreeSet::from([store::JOY_DIR.to_string()]);
    if let Ok(mut staged) = joy_staged().lock() {
        if let Some(own) = staged.remove(root) {
            paths.extend(own);
        }
    }
    paths.into_iter().collect()
}

/// Put a scope back after a commit that did not happen, so the paths are
/// not lost for the next write in the same run.
fn return_joy_paths(root: &Path, paths: Vec<String>) {
    if let Ok(mut staged) = joy_staged().lock() {
        staged.entry(root.to_path_buf()).or_default().extend(paths);
    }
}

/// After a mutating command, commit and optionally push if auto-git >= Commit.
///
/// `summary` is the subject line. `identity` is the Joy identity string as
/// [`crate::identity::Identity::log_user`] writes it: the acting member,
/// optionally followed by `delegated-by:<human>`.
///
/// The commit is signed for the acting member, not for `git config`; in an
/// anonymous project only the opaque member id may reach a commit. It goes
/// through git2 because a project without a git config has nothing for `git
/// commit` to sign with.
pub fn auto_git_post_command(root: &Path, summary: &str, identity: &str) {
    let level = auto_git_level();
    if !level.should_commit() {
        return;
    }

    let project = store::load_project(root).ok();

    let resolved = at_rest_identity(identity, project.as_ref());
    let message = match resolved.split_once(" delegated-by:") {
        Some((member, delegator)) if crate::model::project::is_ai_member(member) => {
            format!("joy: {summary}\n\nDelegated-By: {delegator}")
        }
        _ => format!("joy: {summary}"),
    };
    warn_about_a_missing_item(&message, project.as_ref());
    let signature = match acting_signature(root, identity, project.as_ref()) {
        Ok(signature) => signature,
        Err(e) => {
            eprintln!("Warning: auto-git commit skipped: {e}");
            return;
        }
    };
    let paths = take_joy_paths(root);
    match crate::vcs::forge::commit_index_paths(root, &paths, &message, &signature.0, &signature.1)
    {
        // nothing under joy's paths that HEAD does not already carry
        Ok(None) => return,
        Ok(Some(_)) => {}
        Err(e) => {
            eprintln!("Warning: auto-git commit failed: {e}");
            return_joy_paths(root, paths);
            return;
        }
    }

    push_if_asked(root, level);
}

fn push_if_asked(root: &Path, level: AutoGit) {
    if !level.should_push() {
        return;
    }
    let vcs = default_vcs();
    let remote = vcs.default_remote(root).unwrap_or_else(|_| "origin".into());
    if let Err(e) = vcs.push(root, &remote) {
        say_contact_aside(
            root,
            "auto-git push failed",
            "the commit stays local, the next joy write retries",
            &e,
        );
    }
}

/// What became of the changes a sync made in a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCommit {
    /// One commit carries them; this is its id.
    Written(String),
    /// The sync changed nothing that joy commits.
    Nothing,
    /// `workflow.auto-git: off`: joy touches git for nobody.
    Off,
    /// They stay in the checkout, and this says why.
    Left(String),
}

/// The message of the commit a sync's changes go into: what this joy did, under
/// a subject that names no item. It names no version, since the only one joy
/// knows is this clone's last sync, which says nothing about the repository.
pub fn project_update_message(to: &str, delegator: Option<&str>) -> String {
    let subject = format!("chore(joy): project files refreshed by joy {to} [no-item]");
    let body =
        format!("joy brought the files it manages in this project in line with version {to}.");
    match delegator {
        Some(delegator) => format!("{subject}\n\n{body}\n\nDelegated-By: {delegator}"),
        None => format!("{subject}\n\n{body}"),
    }
}

/// Commit what a sync changed as ONE commit with exactly those paths. `changed`
/// is [`crate::update::changed_since`]'s answer; `identity` is the acting
/// member in event-log form (empty: the project says who acts). It does not
/// wait for `workflow.auto-git: commit`, since uncommitted sync changes are
/// taken for a leftover and thrown away; only `off` holds it back.
pub fn commit_project_update(
    root: &Path,
    changed: &crate::update::Changed,
    identity: &str,
) -> UpdateCommit {
    commit_project_update_at(root, changed, identity, auto_git_level())
}

fn commit_project_update_at(
    root: &Path,
    changed: &crate::update::Changed,
    identity: &str,
    level: AutoGit,
) -> UpdateCommit {
    if changed.paths.is_empty() {
        return UpdateCommit::Nothing;
    }
    if level == AutoGit::Off {
        return UpdateCommit::Off;
    }
    // Without an earlier commit nothing is a leftover: a commit of joy's own
    // would be the first one and hold a part of what the person's first commit
    // is for.
    if crate::vcs::forge::head_oid(root).is_none() {
        return UpdateCommit::Left(
            "this repository has no commit yet; the files go into its first one".to_string(),
        );
    }
    let project = store::load_project(root).ok();
    let resolved = at_rest_identity(identity, project.as_ref());
    let delegator = match resolved.split_once(" delegated-by:") {
        Some((member, delegator)) if crate::model::project::is_ai_member(member) => Some(delegator),
        _ => None,
    };
    let message = project_update_message(crate::update::CURRENT_VERSION, delegator);
    let signature = match acting_signature(root, identity, project.as_ref()) {
        Ok(signature) => signature,
        Err(e) => return UpdateCommit::Left(e.to_string()),
    };
    let wanted: Vec<&str> = changed.paths.iter().map(String::as_str).collect();
    let staged: Vec<String> = match crate::vcs::forge::stage_unignored_paths(root, &wanted) {
        Ok(staged) => staged.into_iter().map(str::to_string).collect(),
        Err(e) => return UpdateCommit::Left(e.to_string()),
    };
    match crate::vcs::forge::commit_index_paths(root, &staged, &message, &signature.0, &signature.1)
    {
        Ok(Some(id)) => {
            push_if_asked(root, level);
            UpdateCommit::Written(id)
        }
        Ok(None) => UpdateCommit::Nothing,
        Err(e) => UpdateCommit::Left(e.to_string()),
    }
}

/// How this host says a forge refusal that is not the command's answer. `root`
/// is the contacted checkout, `headline` what did not happen, `tail` what
/// happens next; the error carries the classifier's verdict.
pub type ContactAside = fn(root: &Path, headline: &str, tail: &str, error: &JoyError);

static CONTACT_ASIDE: OnceLock<ContactAside> = OnceLock::new();

/// Lend joy-core this host's way of saying a forge refusal. The auto-git push
/// is a forge contact and speaks the one contact vocabulary: state word, plain
/// sentence, one next step, in `--json` mode one object on stderr. The `--json`
/// decision and the CLI's next steps live in joy-cli, so the host installs its
/// sink once at its entry point; without one the same is said without JSON and
/// without a `joy` command.
pub fn set_contact_aside(sink: ContactAside) {
    let _ = CONTACT_ASIDE.set(sink);
}

fn say_contact_aside(root: &Path, headline: &str, tail: &str, error: &JoyError) {
    if let Some(sink) = CONTACT_ASIDE.get() {
        sink(root, headline, tail, error);
        return;
    }
    let failure = error.failure();
    let contact = error.contact();
    // The host joy really contacted, so the sentence names no other.
    // Empty when there is none, and then it names none.
    let host = crate::vcs::forge::remote_url(root)
        .map(|url| crate::vcs::contact::host_of(&url))
        .unwrap_or_default();
    let message = contact
        .map(|c| c.message.clone())
        .unwrap_or_else(|| failure.sentence(&host));
    eprintln!("{headline}: {message}");
    eprintln!("  = note: state {}; {tail}", failure.reason());
    if let Some(action) = contact
        .and_then(|c| c.action.clone())
        .or_else(|| failure.guidance().map(str::to_string))
    {
        eprintln!("  = help: {action}");
    }
}

/// The two signature fields for the member `identity` names (event-log form:
/// the acting member first, a `delegated-by:` note may follow). When nobody can
/// be named, the project's own answer is asked, so the person sees the typed
/// message and not git2's parse error.
fn acting_signature(
    root: &Path,
    identity: &str,
    project: Option<&Project>,
) -> Result<(String, String), JoyError> {
    let member = identity.split_whitespace().next().unwrap_or_default();
    if !member.is_empty() {
        return crate::identity::commit_signature(root, member);
    }
    let project = project.ok_or(JoyError::UnknownActingMember)?;
    let member = crate::identity::acting_member(root, project, None)?;
    crate::identity::commit_signature(root, &member)
}

/// The acting member as this project writes it down, for a commit's signature
/// and delegation trailer. `identity` is usually already at rest; auth and
/// crypt paths hand over a raw address, which in an anonymous project may
/// appear in neither signature nor message. A member the project cannot resolve
/// is left as is: the signature gate refuses such a member before any commit.
fn at_rest_identity(identity: &str, project: Option<&Project>) -> String {
    let Some(project) = project else {
        return identity.to_string();
    };
    let mut words = identity.split_whitespace();
    let Some(member) = words.next() else {
        return identity.to_string();
    };
    let key = project
        .member_by_key(member)
        .is_some()
        .then(|| member.to_string())
        .or_else(|| crate::privacy::member_key_for_email(project, member))
        .unwrap_or_else(|| member.to_string());
    let rest: Vec<&str> = words.collect();
    if rest.is_empty() {
        key
    } else {
        format!("{key} {}", rest.join(" "))
    }
}

/// The item reference rule applied to joy's own commit. libgit2 runs no hooks,
/// so `.joy/hooks/commit-msg` never sees it. It warns and proceeds: refusing
/// would strand the write joy already made.
fn warn_about_a_missing_item(message: &str, project: Option<&Project>) {
    let Some(acronym) = project.and_then(|p| p.acronym.as_deref()) else {
        return;
    };
    crate::commit_msg::warn_unless_referenced(message, acronym);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_git_level_returns_default() {
        // Outside a project root, load_config returns default (Add)
        let level = auto_git_level();
        assert_eq!(level, AutoGit::Add);
    }

    use crate::update::Changed;
    use crate::vcs::forge;

    /// A checkout with one commit, in which a sync then changed a file
    /// under `.joy`, changed SECURITY.md and removed an old file, beside
    /// a file of the person's that is none of joy's business.
    fn a_checkout_a_sync_changed() -> (tempfile::TempDir, Changed) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        forge::init_repo(root, "main").unwrap();
        std::fs::create_dir_all(root.join(".joy")).unwrap();
        for (path, content) in [
            (".joy/config.defaults.yaml", "old"),
            ("SECURITY.md", "old"),
            ("retired.md", "old"),
            ("src.rs", "committed"),
        ] {
            std::fs::write(root.join(path), content).unwrap();
        }
        forge::stage_paths(root, &[".joy", "SECURITY.md", "retired.md", "src.rs"]).unwrap();
        forge::commit_index(root, "first [no-item]", "m", "m@e.c").unwrap();

        std::fs::write(root.join("src.rs"), "half finished").unwrap();
        forge::stage_paths(root, &["src.rs"]).unwrap();
        std::fs::write(root.join(".joy/config.defaults.yaml"), "new").unwrap();
        std::fs::write(root.join("SECURITY.md"), "new").unwrap();
        std::fs::remove_file(root.join("retired.md")).unwrap();
        let changed = Changed {
            paths: vec![
                ".joy/config.defaults.yaml".into(),
                "SECURITY.md".into(),
                "retired.md".into(),
            ],
            left: vec![],
            from: Some("0.1.0".into()),
        };
        (dir, changed)
    }

    /// Id, message, author address and changed paths of the last commit.
    fn head_commit(root: &Path) -> (String, String, String, Vec<String>) {
        let repo = git2::Repository::open(root).unwrap();
        let commit = repo.head().unwrap().peel_to_commit().unwrap();
        let id = commit.id().to_string();
        let message = commit.message().unwrap_or_default().to_string();
        let author = commit.author().email().unwrap_or_default().to_string();
        let old = commit.parent(0).unwrap().tree().unwrap();
        let new = commit.tree().unwrap();
        let mut paths = Vec::new();
        {
            let diff = repo
                .diff_tree_to_tree(Some(&old), Some(&new), None)
                .unwrap();
            for delta in diff.deltas() {
                if let Some(path) = delta.new_file().path() {
                    paths.push(path.display().to_string());
                }
            }
        }
        paths.sort();
        (id, message, author, paths)
    }

    #[test]
    fn a_syncs_changes_become_one_commit_with_exactly_those_paths() {
        let (dir, changed) = a_checkout_a_sync_changed();
        let root = dir.path();

        let outcome = commit_project_update_at(root, &changed, "horst@joydev.test", AutoGit::Add);
        let (id, message, author, paths) = head_commit(root);
        assert_eq!(outcome, UpdateCommit::Written(id));
        assert_eq!(
            paths,
            [".joy/config.defaults.yaml", "SECURITY.md", "retired.md"],
            "the removed file is part of it, the person's staged file is not"
        );
        assert_eq!(author, "horst@joydev.test");
        assert_eq!(
            message,
            project_update_message(crate::update::CURRENT_VERSION, None)
        );
        assert!(
            forge::checkout_picture(root).contains_key("src.rs"),
            "the person's work is still theirs to commit"
        );

        assert_eq!(
            commit_project_update_at(root, &changed, "horst@joydev.test", AutoGit::Add),
            UpdateCommit::Nothing
        );
    }

    #[test]
    fn an_ai_members_commit_names_who_delegated() {
        let (dir, changed) = a_checkout_a_sync_changed();
        let outcome = commit_project_update_at(
            dir.path(),
            &changed,
            "claude delegated-by:horst@joydev.test",
            AutoGit::Commit,
        );
        let (id, message, author, _) = head_commit(dir.path());
        assert_eq!(outcome, UpdateCommit::Written(id));
        assert_eq!(author, "claude");
        assert!(
            message.ends_with("\n\nDelegated-By: horst@joydev.test"),
            "{message}"
        );
    }

    #[test]
    fn nothing_is_committed_where_joy_may_not_or_cannot() {
        let (dir, changed) = a_checkout_a_sync_changed();
        let root = dir.path();
        let first = git2::Repository::open(root)
            .unwrap()
            .head()
            .unwrap()
            .target()
            .unwrap();
        let head = || {
            git2::Repository::open(root)
                .unwrap()
                .head()
                .unwrap()
                .target()
                .unwrap()
        };

        assert_eq!(
            commit_project_update_at(root, &changed, "horst@joydev.test", AutoGit::Off),
            UpdateCommit::Off
        );
        assert!(matches!(
            commit_project_update_at(root, &changed, "", AutoGit::Add),
            UpdateCommit::Left(_)
        ));
        assert_eq!(
            commit_project_update_at(root, &Changed::default(), "horst@joydev.test", AutoGit::Add),
            UpdateCommit::Nothing
        );
        assert_eq!(head(), first);
    }

    #[test]
    fn nothing_is_committed_before_the_persons_first_commit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        forge::init_repo(root, "main").unwrap();
        std::fs::create_dir_all(root.join(".joy")).unwrap();
        std::fs::write(root.join(".joy/project.yaml"), "name: fresh").unwrap();
        std::fs::write(root.join("SECURITY.md"), "rendered").unwrap();
        forge::stage_paths(root, &[".joy"]).unwrap();
        let changed = Changed {
            paths: vec!["SECURITY.md".into()],
            left: vec![],
            from: None,
        };

        let outcome = commit_project_update_at(root, &changed, "horst@joydev.test", AutoGit::Add);
        let UpdateCommit::Left(why) = &outcome else {
            panic!("committed into a repository without a commit: {outcome:?}");
        };
        assert!(why.contains("no commit yet"), "{why}");
        assert!(forge::head_oid(root).is_none(), "still no commit");
        assert!(root.join("SECURITY.md").is_file());
    }

    #[test]
    fn the_message_says_what_this_joy_did_and_no_version_before() {
        let message = project_update_message("0.23.0", None);
        assert_eq!(
            message.lines().next(),
            Some("chore(joy): project files refreshed by joy 0.23.0 [no-item]")
        );
        assert!(message.contains("in line with version 0.23.0"), "{message}");
        assert!(!message.contains("from"), "{message}");
        let delegated = project_update_message("0.23.0", Some("horst@joydev.test"));
        assert!(
            delegated.ends_with("Delegated-By: horst@joydev.test"),
            "{delegated}"
        );
    }
}
