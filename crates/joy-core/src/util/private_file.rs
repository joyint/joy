// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A file only this person can read, from its first byte (JOY-02FE-EF).
//!
//! Writing the file and narrowing its mode afterwards leaves a moment in
//! which it carries the umask's rights (usually 0644), and a reader that
//! opens it then keeps its handle. Here the bytes go into a staging file
//! CREATED with 0600 in the same directory, which is then renamed over
//! the target: no name ever points at a wider file, and no reader sees
//! half a document.
//!
//! Windows has no mode bits; the file there is protected by the
//! inherited ACL of the directory it lives in (the person's profile),
//! as every other file joy writes there.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Write `bytes` to `path`, readable and writable by its owner only.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let staging = staging_path(path);
    // A staging file a crashed run left behind would keep its old mode
    // if it were reopened; it is removed so the one below is new.
    let _ = std::fs::remove_file(&staging);
    let written = (|| {
        let mut file = create_new_private(&staging)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    let renamed = written.and_then(|()| std::fs::rename(&staging, path));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    renamed
}

/// Create `dir` and any missing parents, readable by its owner only on
/// Unix (0700). A directory that already exists keeps its rights.
#[cfg(unix)]
pub fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
pub fn create_private_dir_all(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// The staging file: beside the target, because a rename is only atomic
/// inside one file system, and named per process so two writers never
/// share one.
fn staging_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}.new", std::process::id()));
    PathBuf::from(name)
}

/// `create_new` also refuses a link planted under the staging name.
#[cfg(unix)]
fn create_new_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_new_private(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// Under the widest umask, over a file that was wider, the file is
    /// 0600 and holds the new bytes; nothing is left beside it.
    #[test]
    fn the_file_is_private_whatever_the_umask_and_whatever_was_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret.json");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        // nextest runs every test in a process of its own
        // SAFETY: umask has no preconditions.
        let old = unsafe { libc::umask(0) };
        let written = write_private(&path, b"new");
        unsafe { libc::umask(old) };
        written.unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// A directory created under the widest umask is 0700; one that
    /// already exists keeps its rights.
    #[test]
    fn a_new_directory_is_private_and_an_existing_one_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("a").join("b");
        // SAFETY: umask has no preconditions.
        let old = unsafe { libc::umask(0) };
        let made = create_private_dir_all(&dir);
        unsafe { libc::umask(old) };
        made.unwrap();
        assert_eq!(mode(&dir), 0o700);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_private_dir_all(&dir).unwrap();
        assert_eq!(mode(&dir), 0o755);
    }
}
