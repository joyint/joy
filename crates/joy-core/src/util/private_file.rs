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
}
