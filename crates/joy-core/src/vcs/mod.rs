// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! VCS abstraction layer: all version control operations go through the `Vcs`
//! trait; only Git is implemented.
//!
//! There is one git engine, git2: nothing here starts a git process, so the app
//! works without a git binary. libgit2 runs no hooks and no clean or smudge
//! filter, and cannot sign. The hook rule for joy's own commits is enforced in
//! process ([`crate::commit_msg::validate`]), and commit paths are scoped to
//! the paths joy wrote, so a filtered path in a person's checkout is never one
//! of them.

use std::path::Path;

use crate::error::JoyError;

pub trait Vcs {
    fn is_repo(&self, root: &Path) -> bool;

    fn init_repo(&self, root: &Path) -> Result<(), JoyError>;

    fn user_email(&self) -> Result<String, JoyError>;

    /// List all version tags (e.g. v0.5.0), sorted descending.
    fn version_tags(&self, root: &Path) -> Result<Vec<String>, JoyError>;

    /// Get the latest reachable version tag, if any.
    fn latest_version_tag(&self, root: &Path) -> Result<Option<String>, JoyError>;

    /// Read a per-clone VCS-config value, Git-flavoured (`git config --local
    /// <key>`); other backends use the closest equivalent.
    fn config_get(&self, root: &Path, key: &str) -> Result<String, JoyError>;

    /// Write a per-clone VCS-config value. Same semantics as
    /// [`Vcs::config_get`].
    fn config_set(&self, root: &Path, key: &str, value: &str) -> Result<(), JoyError>;
}

pub struct GitVcs;

/// How this host contacts a forge from a person's or agent's checkout: the
/// machine's own credentials, for the host kind the entry point decided. The
/// prompt rule hangs off it, so a hook, a worker and an agent under
/// `JOY_SESSION` are never asked anything.
fn local_auth() -> forge::Auth {
    forge::Auth::LocalAs(crate::host::process_host())
}

impl Vcs for GitVcs {
    fn is_repo(&self, root: &Path) -> bool {
        forge::is_worktree(root)
    }

    fn init_repo(&self, root: &Path) -> Result<(), JoyError> {
        forge::init_worktree(root).map_err(|e| JoyError::Git(format!("git init failed: {e}")))
    }

    fn user_email(&self) -> Result<String, JoyError> {
        forge::user_email().ok_or_else(|| JoyError::Git("git user.email is empty".into()))
    }

    fn version_tags(&self, root: &Path) -> Result<Vec<String>, JoyError> {
        Ok(forge::version_tags(root))
    }

    fn latest_version_tag(&self, root: &Path) -> Result<Option<String>, JoyError> {
        Ok(forge::describe_version_tag(root))
    }

    fn config_get(&self, root: &Path, key: &str) -> Result<String, JoyError> {
        forge::local_config_get(root, key)
            .ok_or_else(|| JoyError::Git(format!("git config --local {key} is not set")))
    }

    fn config_set(&self, root: &Path, key: &str, value: &str) -> Result<(), JoyError> {
        forge::local_config_set(root, key, value)
            .map_err(|e| JoyError::Git(format!("git config --local {key} failed: {e}")))
    }
}

/// The version of the git engine joy runs on: libgit2's, whether or not a git
/// binary is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub raw: String,
}

/// The oldest libgit2 whose behaviour joy is written against. The
/// vendored library is compiled into this binary, so this can only fail
/// for a build that linked a system libgit2 on purpose.
const MIN_ENGINE_MAJOR: u32 = 1;

impl GitVcs {
    /// The git engine's version. Infallible in practice (the library is linked
    /// in), fallible in signature.
    pub fn version(&self) -> Result<GitVersion, JoyError> {
        let (major, minor, patch) = git2::Version::get().libgit2_version();
        Ok(GitVersion {
            major,
            minor,
            patch,
            raw: format!("libgit2 {major}.{minor}.{patch}"),
        })
    }

    pub fn check_version(&self) -> Result<GitVersion, JoyError> {
        let v = self.version()?;
        if v.major < MIN_ENGINE_MAJOR {
            return Err(JoyError::Git(format!(
                "the git engine is {} and joy needs libgit2 {MIN_ENGINE_MAJOR}.0 or newer",
                v.raw
            )));
        }
        Ok(v)
    }
}

impl GitVcs {
    pub fn add(&self, root: &Path, paths: &[&str]) -> Result<(), JoyError> {
        forge::stage_paths(root, paths).map_err(|e| JoyError::Git(format!("git add failed: {e}")))
    }

    /// Stage the files joy itself wrote: [`GitVcs::add`] without the
    /// paths a `.gitignore` rule matches, over one open of the
    /// repository. The paths that were staged come back.
    pub fn add_unignored<'p>(
        &self,
        root: &Path,
        paths: &[&'p str],
    ) -> Result<Vec<&'p str>, JoyError> {
        forge::stage_unignored_paths(root, paths)
            .map_err(|e| JoyError::Git(format!("git add failed: {e}")))
    }

    /// True if `path` matches a .gitignore pattern, tracked or not. Errors
    /// count as "not ignored", so genuine staging attempts surface through the
    /// regular `add` error path.
    pub fn is_ignored(&self, root: &Path, path: &str) -> bool {
        forge::is_ignored(root, path)
    }

    /// Stage all changes (`git add -A`). In a person's checkout prefer the
    /// scoped [`GitVcs::add`]: this takes whatever lies around. A path an
    /// external content filter governs is refused by name
    /// ([`forge::stage_all`]): libgit2 runs no filter program, so a changed
    /// `filter=lfs` asset would be staged as its own bytes.
    pub fn add_all(&self, root: &Path) -> Result<(), JoyError> {
        forge::stage_all(root).map_err(|e| JoyError::Git(format!("git add -A failed: {e}")))
    }

    /// Create a commit signed for the member this project says is acting (joy's
    /// identity resolution, not `git config`, so a project founded without one
    /// can be committed to). It commits the whole index, so like
    /// [`GitVcs::add_all`] it is for a host that staged what it wanted; a
    /// person's checkout wants [`forge::commit_index_paths`]. A path an
    /// external content filter governs is refused by name.
    pub fn commit(&self, root: &Path, message: &str) -> Result<(), JoyError> {
        let (name, email) = crate::identity::acting_signature(root)?;
        forge::commit_index(root, message, &name, &email)
            .map(|_| ())
            .map_err(|e| JoyError::Git(format!("git commit failed: {e}")))
    }

    pub fn tag_annotated(&self, root: &Path, name: &str, body: &str) -> Result<(), JoyError> {
        let (author, email) = crate::identity::acting_signature(root)?;
        forge::tag_annotated(root, name, body, &author, &email)
            .map_err(|e| JoyError::Git(format!("git tag -a {name} failed: {e}")))
    }

    pub fn tag(&self, root: &Path, name: &str) -> Result<(), JoyError> {
        forge::tag_lightweight(root, name)
            .map_err(|e| JoyError::Git(format!("git tag {name} failed: {e}")))
    }

    /// Push the current branch to the forge. `remote` names what the caller
    /// believed it was pushing to; the remote contacted is `origin` or else the
    /// first configured one, as [`GitVcs::default_remote`] answers, so throttle
    /// key, credential and host agree.
    pub fn push(&self, root: &Path, remote: &str) -> Result<(), JoyError> {
        forge::push(root, &local_auth())
            .map_err(|e| contact::as_joy_error(&format!("git push {remote}"), e))
    }

    pub fn push_tag(&self, root: &Path, remote: &str, tag: &str) -> Result<(), JoyError> {
        forge::push_tag(root, &local_auth(), tag)
            .map_err(|e| contact::as_joy_error(&format!("git push {remote} {tag}"), e))
    }

    pub fn push_with_tags(&self, root: &Path, remote: &str) -> Result<(), JoyError> {
        self.push(root, remote)?;
        forge::push_all_tags(root, &local_auth())
            .map_err(|e| contact::as_joy_error(&format!("git push {remote} --tags"), e))
    }

    /// The remote joy contacts for this checkout: `origin` when it is
    /// configured, otherwise the first one.
    pub fn default_remote(&self, root: &Path) -> Result<String, JoyError> {
        forge::default_remote_name(root).ok_or_else(|| JoyError::Git("no remote configured".into()))
    }

    pub fn remote_url(&self, root: &Path, remote: &str) -> Result<String, JoyError> {
        forge::remotes(root)
            .into_iter()
            .find(|(name, _)| name == remote)
            .map(|(_, url)| url)
            .ok_or_else(|| JoyError::Git(format!("remote {remote} is not configured")))
    }

    /// List every configured remote as `(name, url)` pairs, in the
    /// order git2 returns them. Empty when the repo has no
    /// remotes configured.
    pub fn all_remotes(&self, root: &Path) -> Result<Vec<(String, String)>, JoyError> {
        Ok(forge::remotes(root))
    }

    /// Check if the working tree is clean (what `git status --porcelain`
    /// answered: an untracked file counts as dirty).
    pub fn is_clean(&self, root: &Path) -> Result<bool, JoyError> {
        Ok(!forge::worktree_dirty(root))
    }

    pub fn head_is_tagged(&self, root: &Path) -> bool {
        forge::head_is_tagged(root)
    }
}

pub mod bound;
pub mod certificates;
pub mod contact;
pub mod credential_helper;
pub mod foreign;
pub mod forge;
pub mod known_hosts;
pub mod maintenance;
pub mod proxy;
pub mod remote_url;
pub mod resolver;
pub mod ssh_auth;
pub mod ssh_config;

/// Who is at the other end of an operation: the one type [`crate::host`]
/// declares, set by the entry point of each host.
pub use crate::host::HostKind;

pub fn default_vcs() -> GitVcs {
    GitVcs
}

// Named git helpers, one verb each for the git invocations of joy-cli and
// joy-ai. libgit2 reads the same config files, credentials come from
// `vcs::resolver`, and a person's installed hooks are chained from joy's own.

/// The unix time of a commit, resolved in the CURRENT directory (merge
/// drivers run with the repo as cwd). `None` when the rev does not
/// resolve or the directory is no checkout.
pub fn commit_unix_time(rev: &str) -> Option<i64> {
    let rev = rev.trim();
    // A merge driver whose %O/%A/%B was not substituted hands the
    // placeholder through; it is not a rev and must not be looked up.
    if rev.is_empty() || rev.starts_with('%') {
        return None;
    }
    forge::commit_unix_time(Path::new("."), rev)
}

/// Staged paths relative to the repo root (added/modified/renamed),
/// which is what `git diff --cached --name-only --diff-filter=ACMR`
/// answered.
pub fn staged_paths(root: &Path) -> Vec<String> {
    forge::staged_paths(root)
}

/// Whether `remote` is configured. Local plumbing, no transport, so neither the
/// `forge-net` feature nor ambient credentials. `git remote get-url <name>`
/// fails for a remote carrying only `remote.<name>.pushurl`,
/// `git_remote_lookup` succeeds with either `url` or `pushurl`; a remote joy
/// can push to exists, so the git2 answer stands. The chat gate asks
/// [`forge::default_remote_name`], so probe and contact name one remote.
pub fn remote_exists(root: &Path, remote: &str) -> bool {
    git2::Repository::discover(root)
        .and_then(|repo| repo.find_remote(remote).map(|_| ()))
        .is_ok()
}

pub fn path_is_tracked(root: &Path, path: &str) -> bool {
    forge::path_is_tracked(root, path)
}

/// The files git tracks under `root`, relative to it, sorted; without
/// joy's own bookkeeping under `.joy/`.
pub fn tracked_files(root: &Path) -> Vec<String> {
    forge::tracked_files(root)
}

/// Untrack `path` (keep the file). Warns and answers false on failure.
pub fn rm_cached(root: &Path, path: &str) -> bool {
    match forge::untrack_path(root, path) {
        Ok(gone) => gone > 0,
        Err(e) => {
            eprintln!("Warning: could not untrack {path}: {e}");
            false
        }
    }
}

/// Remove `path` from tree and index. Warns and answers false on failure.
pub fn rm_hard(root: &Path, path: &str) -> bool {
    match forge::remove_path(root, path) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("Warning: could not remove {path}: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The address of the repository the process stands in. The case
    /// moves the working directory, which cargo-nextest allows: every
    /// case runs in a process of its own.
    #[test]
    fn git_vcs_user_email() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        repo.config()
            .unwrap()
            .set_str("user.email", "someone@example.com")
            .unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        assert_eq!(GitVcs.user_email().unwrap(), "someone@example.com");
    }

    #[test]
    fn remote_exists_answers_off_the_configured_remotes() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        repo.remote("origin", "https://example.invalid/a.git")
            .unwrap();

        assert!(remote_exists(dir.path(), "origin"));
        assert!(!remote_exists(dir.path(), "upstream"));

        // A remote with a push url and no fetch url exists too: joy asks
        // whether there is a remote to push to.
        repo.config()
            .unwrap()
            .set_str("remote.mirror.pushurl", "https://example.invalid/b.git")
            .unwrap();
        assert!(remote_exists(dir.path(), "mirror"));

        let plain = tempfile::tempdir().unwrap();
        assert!(!remote_exists(plain.path(), "origin"));
    }

    #[test]
    fn git_vcs_is_repo() {
        let vcs = GitVcs;
        assert!(vcs.is_repo(Path::new(".")));
    }

    #[test]
    fn the_engine_reports_its_own_version() {
        let vcs = GitVcs;
        let v = vcs.check_version().unwrap();
        assert!(v.major >= MIN_ENGINE_MAJOR);
        assert!(v.raw.starts_with("libgit2 "), "{}", v.raw);
        assert_eq!(v, vcs.version().unwrap());
    }

    #[test]
    fn git_clean_check() {
        let vcs = GitVcs;
        let _ = vcs.is_clean(Path::new("."));
    }
}
