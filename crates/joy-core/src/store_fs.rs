// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! File access for the files joy keeps in a project: `.joy` and the few beside
//! it ([`PROJECT_NAMES`]).
//!
//! With the feature `confined-store` links on the way from the project
//! directory to such a file are refused instead of followed, and so is `..`. On
//! Linux every directory on that way is opened in turn and held until the file
//! is reached, and only a plain file of at most `MAX_READ` bytes is opened to
//! read; elsewhere the way is checked before the access. Without the feature,
//! and for any other path, these are the functions of `std::fs`.

use std::ffi::OsString;
use std::fs::{File, FileType, OpenOptions};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::path::{Component, Path, PathBuf};

const CONFINED: bool = cfg!(feature = "confined-store");

/// The longest file that is opened to read.
#[cfg(target_os = "linux")]
pub const MAX_READ: u64 = 64 * 1024 * 1024;

/// The names in the project directory under which joy reads and writes.
const PROJECT_NAMES: &[&str] = &[
    crate::store::JOY_DIR,
    "SECURITY.md",
    ".gitattributes",
    ".gitignore",
    ".github",
    ".gitea",
    ".gitlab-ci.yml",
];

/// The place of `name` below `dir`, also when it begins with a slash.
pub fn below(dir: &Path, name: &str) -> PathBuf {
    dir.join(name.trim_start_matches('/'))
}

pub fn open(path: &Path, options: &mut OpenOptions) -> Result<File> {
    let Some((root, parts)) = confined(path)? else {
        return options.open(path);
    };
    let (dirs, name) = split(&parts)?;
    way::open(&way::enter(&root, dirs, false)?, name, options)
}

pub fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let path = path.as_ref();
    let mut bytes = Vec::new();
    open(path, OpenOptions::new().read(true))?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn read_to_string(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    let mut text = String::new();
    open(path, OpenOptions::new().read(true))?.read_to_string(&mut text)?;
    Ok(text)
}

pub fn write(path: impl AsRef<Path>, content: impl AsRef<[u8]>) -> Result<()> {
    open(
        path.as_ref(),
        OpenOptions::new().write(true).create(true).truncate(true),
    )?
    .write_all(content.as_ref())
}

pub fn create_dir_all(path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    let Some((root, parts)) = confined(path)? else {
        return std::fs::create_dir_all(path);
    };
    std::fs::create_dir_all(&root)?;
    way::enter(&root, &parts, true).map(|_| ())
}

pub fn remove_file(path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    at(path, |path| std::fs::remove_file(path))
}

pub fn remove_dir(path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    at(path, |path| std::fs::remove_dir(path))
}

pub fn remove_dir_all(path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    at(path, |path| std::fs::remove_dir_all(path))
}

pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<()> {
    at(from.as_ref(), |from| {
        at(to.as_ref(), |to| std::fs::rename(from, to))
    })
}

pub fn read_dir(path: impl AsRef<Path>) -> Result<ReadDir> {
    let path = path.as_ref();
    let inner = match confined(path)? {
        None => std::fs::read_dir(path)?,
        Some((root, parts)) => std::fs::read_dir(way::enter(&root, &parts, false)?.path())?,
    };
    Ok(ReadDir {
        inner,
        dir: path.to_path_buf(),
    })
}

/// [`std::fs::ReadDir`], its entries named by the path that was asked for.
pub struct ReadDir {
    inner: std::fs::ReadDir,
    dir: PathBuf,
}

pub struct DirEntry {
    inner: std::fs::DirEntry,
    path: PathBuf,
}

impl Iterator for ReadDir {
    type Item = Result<DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        let entry = self.inner.next()?;
        Some(entry.map(|inner| DirEntry {
            path: self.dir.join(inner.file_name()),
            inner,
        }))
    }
}

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    pub fn file_name(&self) -> OsString {
        self.inner.file_name()
    }

    pub fn file_type(&self) -> Result<FileType> {
        self.inner.file_type()
    }

    /// Size and times of the entry itself, never of what a link points to.
    pub fn metadata(&self) -> Result<std::fs::Metadata> {
        self.inner.metadata()
    }
}

/// An access that does not follow a link in the last place of `path`.
fn at<R>(path: &Path, access: impl FnOnce(&Path) -> Result<R>) -> Result<R> {
    let Some((root, parts)) = confined(path)? else {
        return access(path);
    };
    let (dirs, name) = split(&parts)?;
    let dir = way::enter(&root, dirs, false)?;
    access(&dir.path().join(name))
}

/// The project directory and the names below it, for a path whose links are
/// refused.
fn confined(path: &Path) -> Result<Option<(PathBuf, Vec<OsString>)>> {
    if !CONFINED {
        return Ok(None);
    }
    let mut components = path.components();
    let mut root = PathBuf::new();
    let mut parts = Vec::new();
    for component in components.by_ref() {
        if PROJECT_NAMES
            .iter()
            .any(|name| component.as_os_str() == *name)
        {
            parts.push(component.as_os_str().to_os_string());
            break;
        }
        root.push(component);
    }
    if parts.is_empty() {
        return Ok(None);
    }
    for component in components {
        match component {
            Component::Normal(name) => parts.push(name.to_os_string()),
            _ => {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "the path is not inside the project",
                ))
            }
        }
    }
    if root.as_os_str().is_empty() {
        root.push(".");
    }
    Ok(Some((root, parts)))
}

fn split(parts: &[OsString]) -> Result<(&[OsString], &OsString)> {
    parts
        .split_last()
        .map(|(name, dirs)| (dirs, name))
        .ok_or_else(|| Error::from(ErrorKind::InvalidInput))
}

fn refused() -> Error {
    Error::other("a link among the project files is not followed")
}

fn make_dir(path: &Path) -> Result<()> {
    match std::fs::create_dir(path) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => Err(e),
        _ => Ok(()),
    }
}

/// The way to a directory below the project, one name at a time.
#[cfg(target_os = "linux")]
mod way {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    /// `error`, or the refusal when a link at `path` is what caused it.
    fn said(error: Error, path: &Path) -> Error {
        if path.is_symlink() {
            refused()
        } else {
            error
        }
    }

    /// A directory held open.
    pub(super) struct Dir(File);

    impl Dir {
        pub(super) fn path(&self) -> PathBuf {
            PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
        }
    }

    fn open_dir(path: &Path, flags: i32) -> Result<Dir> {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | flags)
            .open(path)
            .map(Dir)
    }

    pub(super) fn enter(root: &Path, dirs: &[OsString], create: bool) -> Result<Dir> {
        let mut dir = open_dir(root, 0)?;
        for name in dirs {
            let next = dir.path().join(name);
            if create {
                make_dir(&next)?;
            }
            dir = open_dir(&next, libc::O_NOFOLLOW).map_err(|e| said(e, &next))?;
        }
        Ok(dir)
    }

    pub(super) fn open(dir: &Dir, name: &OsString, options: &mut OpenOptions) -> Result<File> {
        let path = dir.path().join(name);
        let file = options
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(|e| said(e, &path))?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(Error::other("a project file is a plain file"));
        }
        if meta.len() > MAX_READ && reads(&file)? {
            return Err(Error::new(
                ErrorKind::FileTooLarge,
                "the project file is too large to read",
            ));
        }
        Ok(file)
    }

    fn reads(file: &File) -> Result<bool> {
        // SAFETY: the descriptor is open for as long as `file` lives.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        if flags == -1 {
            return Err(Error::last_os_error());
        }
        Ok(flags & libc::O_ACCMODE != libc::O_WRONLY)
    }
}

#[cfg(not(target_os = "linux"))]
mod way {
    use super::*;

    pub(super) struct Dir(PathBuf);

    impl Dir {
        pub(super) fn path(&self) -> PathBuf {
            self.0.clone()
        }
    }

    pub(super) fn enter(root: &Path, dirs: &[OsString], create: bool) -> Result<Dir> {
        let mut dir = root.to_path_buf();
        for name in dirs {
            dir.push(name);
            if create {
                make_dir(&dir)?;
            }
            if dir.is_symlink() {
                return Err(refused());
            }
        }
        Ok(Dir(dir))
    }

    pub(super) fn open(dir: &Dir, name: &OsString, options: &mut OpenOptions) -> Result<File> {
        let path = dir.0.join(name);
        if path.is_symlink() {
            return Err(refused());
        }
        options.open(&path)
    }
}

#[cfg(all(test, unix, feature = "confined-store"))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A project with one file in `.joy/items`, and a directory beside it.
    fn stage() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let base = tempfile::tempdir().unwrap();
        let items = base.path().join("project/.joy/items");
        let outside = base.path().join("outside");
        std::fs::create_dir_all(&items).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(items.join("a.yaml"), "inside").unwrap();
        std::fs::write(outside.join("a.yaml"), "outside").unwrap();
        (base, items, outside)
    }

    fn all_refused(path: &Path, free: &Path) {
        assert!(read(path).is_err());
        assert!(read_to_string(path).is_err());
        assert!(write(path, "x").is_err());
        assert!(rename(path, free.join("b.yaml")).is_err());
        assert!(rename(free.join("free.yaml"), path).is_err());
        assert!(remove_file(path).is_err());
        assert!(read_dir(path.parent().unwrap()).is_err());
        assert!(create_dir_all(path.parent().unwrap().join("new")).is_err());
        assert!(remove_dir_all(path.parent().unwrap().join("sub")).is_err());
    }

    #[test]
    fn without_links_it_is_the_plain_file_system() {
        let (_base, items, _) = stage();
        let deep = items.join("one/two");
        create_dir_all(&deep).unwrap();
        create_dir_all(&deep).unwrap();
        write(deep.join("b.yaml"), "b").unwrap();
        write(deep.join("b.yaml"), "c").unwrap();
        rename(deep.join("b.yaml"), items.join("b.yaml")).unwrap();
        assert_eq!(read_to_string(items.join("b.yaml")).unwrap(), "c");
        let mut names: Vec<PathBuf> = read_dir(&items)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                items.join("a.yaml"),
                items.join("b.yaml"),
                items.join("one")
            ]
        );
        remove_file(items.join("b.yaml")).unwrap();
        assert_eq!(
            read(items.join("b.yaml")).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            read_dir(items.join("none")).err().unwrap().kind(),
            ErrorKind::NotFound
        );
        remove_dir(&deep).unwrap();
        remove_dir_all(items.join("one")).unwrap();
        assert!(!items.join("one").exists());
    }

    #[test]
    fn a_linked_directory_is_refused() {
        let (base, items, outside) = stage();
        std::fs::create_dir(outside.join("sub")).unwrap();
        std::fs::write(base.path().join("project/.joy/free.yaml"), "free").unwrap();
        std::fs::remove_dir_all(&items).unwrap();
        symlink(&outside, &items).unwrap();
        all_refused(&items.join("a.yaml"), &base.path().join("project/.joy"));
        assert_eq!(
            std::fs::read_to_string(outside.join("a.yaml")).unwrap(),
            "outside"
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 2);
    }

    #[test]
    fn a_linked_store_is_refused() {
        let (base, _, _) = stage();
        let linked = base.path().join("linked");
        std::fs::create_dir(&linked).unwrap();
        symlink(base.path().join("project/.joy"), linked.join(".joy")).unwrap();
        assert!(read(linked.join(".joy/items/a.yaml")).is_err());
        assert!(read_dir(linked.join(".joy")).is_err());
    }

    #[test]
    fn a_linked_file_is_refused_and_only_the_link_is_removed() {
        let (_base, items, outside) = stage();
        let link = items.join("link.yaml");
        symlink(outside.join("a.yaml"), &link).unwrap();
        assert_eq!(
            read(&link).unwrap_err().to_string(),
            "a link among the project files is not followed"
        );
        assert!(write(&link, "x").is_err());
        let free = items.join("free.yaml");
        symlink(outside.join("new.yaml"), &free).unwrap();
        assert!(write(&free, "x").is_err());
        assert!(!outside.join("new.yaml").exists());
        remove_file(&link).unwrap();
        assert!(!link.is_symlink());
        assert_eq!(
            std::fs::read_to_string(outside.join("a.yaml")).unwrap(),
            "outside"
        );
    }

    #[test]
    fn a_name_stays_below_its_directory() {
        let (_base, items, outside) = stage();
        let absolute = below(&items, outside.join("a.yaml").to_str().unwrap());
        assert!(absolute.starts_with(&items));
        assert!(read(&absolute).is_err());
        assert!(read(below(&items, "../../../outside/a.yaml")).is_err());
        assert_eq!(read_to_string(below(&items, "a.yaml")).unwrap(), "inside");
    }

    #[test]
    fn the_files_beside_the_store_are_refused_as_links_too() {
        let (base, _items, outside) = stage();
        let project = base.path().join("project");
        for name in ["SECURITY.md", ".gitattributes", ".gitignore"] {
            let file = project.join(name);
            write(&file, "plain").unwrap();
            assert_eq!(read_to_string(&file).unwrap(), "plain");
            remove_file(&file).unwrap();
            symlink(outside.join("a.yaml"), &file).unwrap();
            assert!(read(&file).is_err());
            assert!(write(&file, "x").is_err());
        }
        symlink(&outside, project.join(".github")).unwrap();
        assert!(remove_file(project.join(".github/a.yaml")).is_err());
        symlink(outside.join("a.yaml"), project.join("README.md")).unwrap();
        assert_eq!(read(project.join("README.md")).unwrap(), b"outside");
        assert_eq!(read(outside.join("a.yaml")).unwrap(), b"outside");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_named_pipe_is_refused_at_once() {
        let (_base, items, _) = stage();
        let pipe = items.join("pipe.yaml");
        let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        // SAFETY: the name is NUL-terminated and outlives the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let read = read(&pipe).is_err();
            let write = write(&pipe, "x").is_err();
            let both = open(&pipe, OpenOptions::new().read(true).write(true)).is_err();
            done.send((read, write, both)).unwrap();
        });
        assert_eq!(
            finished.recv_timeout(std::time::Duration::from_secs(10)),
            Ok((true, true, true))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_directory_is_not_opened_as_a_file() {
        let (_base, items, _) = stage();
        assert!(open(&items, OpenOptions::new().read(true)).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_above_the_limit_is_not_read_but_replaced() {
        let (_base, items, _) = stage();
        let file = items.join("large.yaml");
        let size = |len| {
            File::options()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&file)
                .unwrap()
                .set_len(len)
                .unwrap()
        };
        size(MAX_READ);
        assert!(open(&file, OpenOptions::new().read(true)).is_ok());
        size(MAX_READ + 1);
        assert_eq!(read(&file).unwrap_err().kind(), ErrorKind::FileTooLarge);
        assert!(read_to_string(&file).is_err());
        write(&file, "small").unwrap();
        assert_eq!(read_to_string(&file).unwrap(), "small");
    }

    /// Runs `work` while `a` and `b` change places over and over.
    #[cfg(target_os = "linux")]
    fn while_exchanged(a: &Path, b: &Path, work: impl FnOnce()) {
        use std::sync::atomic::{AtomicBool, Ordering};
        let done = AtomicBool::new(false);
        let name = |path: &Path| std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        let (a, b) = (name(a), name(b));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    // SAFETY: both names are NUL-terminated and outlive the call.
                    unsafe {
                        libc::syscall(
                            libc::SYS_renameat2,
                            libc::AT_FDCWD,
                            a.as_ptr(),
                            libc::AT_FDCWD,
                            b.as_ptr(),
                            libc::RENAME_EXCHANGE,
                        )
                    };
                }
            });
            let worked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            done.store(true, Ordering::Relaxed);
            worked.unwrap();
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_directory_replaced_by_a_link_meanwhile_is_refused() {
        let (base, items, outside) = stage();
        let spare = base.path().join("project/.joy/spare");
        symlink(&outside, &spare).unwrap();
        while_exchanged(&items, &spare, || {
            for _ in 0..20_000 {
                if let Ok(text) = read_to_string(items.join("a.yaml")) {
                    assert_eq!(text, "inside");
                }
                let _ = write(items.join("b.yaml"), "x");
            }
        });
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_replaced_by_a_link_meanwhile_is_refused() {
        let (base, _items, outside) = stage();
        let file = base.path().join("project/SECURITY.md");
        let spare = base.path().join("project/spare");
        std::fs::write(&file, "inside").unwrap();
        symlink(outside.join("a.yaml"), &spare).unwrap();
        while_exchanged(&file, &spare, || {
            for _ in 0..20_000 {
                if let Ok(text) = read_to_string(&file) {
                    assert!(text.is_empty() || text == "inside", "{text}");
                }
                let _ = write(&file, "inside");
            }
        });
        assert_eq!(
            std::fs::read_to_string(outside.join("a.yaml")).unwrap(),
            "outside"
        );
    }
}
