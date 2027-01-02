// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Reading a directory another program wrote: one component at a time, no link
//! followed, regular files only, every size bounded.

use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::Stop;

pub(super) const DEPTH: usize = 128;
pub(super) const PATH: usize = 3000;
const ENTRIES: usize = 2_000_000;
const BYTES: u64 = 16 << 30;
const LINK: usize = 4096;
const FRESH: &str = ".joy-vcs.new";

pub(super) enum Kind {
    Dir,
    File { exec: bool },
    Link,
    Other,
}

/// What one take-over may read in all.
pub(super) struct Budget {
    entries: usize,
    bytes: u64,
}

impl Budget {
    pub(super) fn new() -> Self {
        Self {
            entries: ENTRIES,
            bytes: BYTES,
        }
    }

    pub(super) fn entry(&mut self) -> Result<(), Stop> {
        self.entries = self
            .entries
            .checked_sub(1)
            .ok_or_else(|| Stop::refused(None, "the copy holds too many files"))?;
        Ok(())
    }

    pub(super) fn bytes(&mut self, len: u64) -> Result<(), Stop> {
        self.bytes = self
            .bytes
            .checked_sub(len)
            .ok_or_else(|| Stop::refused(None, "the copy is too large"))?;
        Ok(())
    }
}

pub(super) struct Dir(OwnedFd);

fn name(name: &OsStr) -> io::Result<CString> {
    let bytes = name.as_bytes();
    if matches!(bytes, b"" | b"." | b"..") || bytes.contains(&b'/') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(CString::new(bytes)?)
}

fn open_at(dir: i32, name: &CStr, flags: i32) -> io::Result<OwnedFd> {
    // SAFETY: `name` ends in a zero byte, and the descriptor is owned from here.
    unsafe {
        let fd = libc::openat(
            dir,
            name.as_ptr(),
            flags | libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedFd::from_raw_fd(fd))
    }
}

fn done(code: i32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn no_error_yet() {
    // SAFETY: the address is the calling thread's own.
    unsafe {
        #[cfg(target_os = "linux")]
        {
            *libc::__errno_location() = 0;
        }
        #[cfg(target_os = "android")]
        {
            *libc::__errno() = 0;
        }
        #[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
        {
            *libc::__error() = 0;
        }
    }
}

impl Dir {
    /// The directory at `path`. Only its last component may not be a link.
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        open_at(libc::AT_FDCWD, &path, libc::O_DIRECTORY).map(Self)
    }

    pub(super) fn dir(&self, entry: &OsStr) -> io::Result<Self> {
        open_at(self.0.as_raw_fd(), &name(entry)?, libc::O_DIRECTORY).map(Self)
    }

    /// The directory `path` names below this one; none when one is missing.
    pub(super) fn below<'a>(
        &self,
        path: impl IntoIterator<Item = &'a str>,
    ) -> io::Result<Option<Self>> {
        let mut at: Option<Self> = None;
        for part in path {
            match at.as_ref().unwrap_or(self).dir(OsStr::new(part)) {
                Ok(dir) => at = Some(dir),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        Ok(at)
    }

    pub(super) fn names(&self, budget: &mut Budget) -> Result<Vec<OsString>, Stop> {
        let fresh = open_at(self.0.as_raw_fd(), c".", libc::O_DIRECTORY).map_err(unreadable)?;
        // SAFETY: the stream takes the descriptor over and is closed on every
        // way out; an entry is copied before the next one is read.
        unsafe {
            let stream = libc::fdopendir(fresh.as_raw_fd());
            if stream.is_null() {
                return Err(unreadable(io::Error::last_os_error()));
            }
            let _ = fresh.into_raw_fd();
            let mut found = Vec::new();
            let result = loop {
                no_error_yet();
                let entry = libc::readdir(stream);
                if entry.is_null() {
                    let e = io::Error::last_os_error();
                    break match e.raw_os_error() {
                        None | Some(0) => Ok(()),
                        _ => Err(unreadable(e)),
                    };
                }
                let name = CStr::from_ptr((*entry).d_name.as_ptr()).to_bytes();
                if matches!(name, b"." | b"..") {
                    continue;
                }
                if let Err(e) = budget.entry() {
                    break Err(e);
                }
                found.push(OsString::from_vec(name.to_vec()));
            };
            libc::closedir(stream);
            result.map(|()| found)
        }
    }

    pub(super) fn kind(&self, entry: &OsStr) -> io::Result<Kind> {
        let entry = name(entry)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
        // SAFETY: fstatat fills the whole structure when it answers zero.
        let stat = unsafe {
            done(libc::fstatat(
                self.0.as_raw_fd(),
                entry.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            ))?;
            stat.assume_init()
        };
        Ok(match stat.st_mode & libc::S_IFMT {
            libc::S_IFDIR => Kind::Dir,
            libc::S_IFLNK => Kind::Link,
            libc::S_IFREG => Kind::File {
                exec: stat.st_mode & libc::S_IXUSR != 0,
            },
            _ => Kind::Other,
        })
    }

    pub(super) fn file(&self, entry: &OsStr) -> io::Result<(File, u64)> {
        let file = File::from(open_at(
            self.0.as_raw_fd(),
            &name(entry)?,
            libc::O_NONBLOCK | libc::O_NOCTTY,
        )?);
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        Ok((file, meta.len()))
    }

    pub(super) fn read(&self, entry: &OsStr, limit: u64) -> io::Result<Vec<u8>> {
        let (file, len) = self.file(entry)?;
        let mut bytes = Vec::new();
        if len <= limit {
            file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
        }
        if len > limit || bytes.len() as u64 > limit {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        Ok(bytes)
    }

    /// The target of a link, as text.
    pub(super) fn link(&self, entry: &OsStr) -> io::Result<Vec<u8>> {
        let entry = name(entry)?;
        let mut target = vec![0u8; LINK + 1];
        // SAFETY: at most the length of the buffer is written.
        let len = unsafe {
            libc::readlinkat(
                self.0.as_raw_fd(),
                entry.as_ptr(),
                target.as_mut_ptr().cast(),
                target.len(),
            )
        };
        let len = usize::try_from(len).map_err(|_| io::Error::last_os_error())?;
        if len > LINK {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        target.truncate(len);
        Ok(target)
    }

    pub(super) fn again(&self) -> io::Result<Self> {
        open_at(self.0.as_raw_fd(), c".", libc::O_DIRECTORY).map(Self)
    }

    /// Makes the directory `entry` and opens it.
    pub(super) fn make(&self, entry: &OsStr) -> io::Result<Self> {
        let c_name = name(entry)?;
        self.writable()?;
        // SAFETY: `c_name` ends in a zero byte.
        done(unsafe { libc::mkdirat(self.0.as_raw_fd(), c_name.as_ptr(), 0o755) })?;
        self.dir(entry)
    }

    /// Removes `entry` if it is an empty directory.
    pub(super) fn remove_empty(&self, entry: &OsStr) -> io::Result<()> {
        let entry = name(entry)?;
        // SAFETY: `entry` ends in a zero byte.
        done(unsafe { libc::unlinkat(self.0.as_raw_fd(), entry.as_ptr(), libc::AT_REMOVEDIR) })
    }

    /// Writes the file beside `entry` and puts it in its place. What stood
    /// there, a link too, is replaced and not written to.
    pub(super) fn write(&self, entry: &OsStr, bytes: &[u8], exec: bool) -> io::Result<()> {
        self.writable()?;
        self.remove_all(OsStr::new(FRESH))?;
        let fresh = name(OsStr::new(FRESH))?;
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW;
        let mode: libc::c_uint = if exec { 0o755 } else { 0o644 };
        // SAFETY: `fresh` ends in a zero byte, and the descriptor is owned from
        // here.
        let mut file = unsafe {
            let fd = libc::openat(
                self.0.as_raw_fd(),
                fresh.as_ptr(),
                flags | libc::O_CLOEXEC,
                mode,
            );
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            File::from_raw_fd(fd)
        };
        io::Write::write_all(&mut file, bytes)?;
        self.put(&fresh, entry)
    }

    pub(super) fn write_link(&self, entry: &OsStr, target: &[u8]) -> io::Result<()> {
        self.writable()?;
        self.remove_all(OsStr::new(FRESH))?;
        let fresh = name(OsStr::new(FRESH))?;
        let target = CString::new(target)?;
        // SAFETY: both end in a zero byte.
        done(unsafe { libc::symlinkat(target.as_ptr(), self.0.as_raw_fd(), fresh.as_ptr()) })?;
        self.put(&fresh, entry)
    }

    fn put(&self, fresh: &CStr, entry: &OsStr) -> io::Result<()> {
        let entry = name(entry)?;
        let dir = self.0.as_raw_fd();
        // SAFETY: both names end in a zero byte.
        done(unsafe { libc::renameat(dir, fresh.as_ptr(), dir, entry.as_ptr()) })
    }

    fn writable(&self) -> io::Result<()> {
        let mode = File::from(self.0.try_clone()?).metadata()?.mode();
        if mode & 0o700 == 0o700 {
            return Ok(());
        }
        let mode = (mode & 0o777 | 0o700) as libc::mode_t;
        // SAFETY: the descriptor is open.
        done(unsafe { libc::fchmod(self.0.as_raw_fd(), mode) })
    }

    fn unlink(&self, entry: &CStr, flags: i32) -> io::Result<()> {
        // SAFETY: `entry` ends in a zero byte.
        match done(unsafe { libc::unlinkat(self.0.as_raw_fd(), entry.as_ptr(), flags) }) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// Removes `entry` and all it holds. Directories further down are moved up
    /// before they are emptied, so depth costs no descriptors.
    pub(super) fn remove(&self, entry: &OsStr) -> Result<(), Stop> {
        self.remove_all(entry)
            .map_err(|e| Stop::Failed(anyhow::Error::new(e).context("a copy could not be removed")))
    }

    fn remove_all(&self, entry: &OsStr) -> io::Result<()> {
        let Some(top) = self.emptied(entry)? else {
            return Ok(());
        };
        let mut moved = 0u64;
        loop {
            let names = top.all_names()?;
            if names.is_empty() {
                break;
            }
            for name_here in names {
                let Some(below) = top.emptied(&name_here)? else {
                    continue;
                };
                for deep in below.all_names()? {
                    if below.emptied(&deep)?.is_some() {
                        let from = name(&deep)?;
                        let to = loop {
                            moved += 1;
                            let to = format!(".moved-{moved}");
                            match top.kind(OsStr::new(&to)) {
                                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                                    break CString::new(to)?
                                }
                                Err(e) => return Err(e),
                                Ok(_) => {}
                            }
                        };
                        // SAFETY: both names end in a zero byte.
                        done(unsafe {
                            libc::renameat(
                                below.0.as_raw_fd(),
                                from.as_ptr(),
                                top.0.as_raw_fd(),
                                to.as_ptr(),
                            )
                        })?;
                    }
                }
                top.unlink(&name(&name_here)?, libc::AT_REMOVEDIR)?;
            }
        }
        self.unlink(&name(entry)?, libc::AT_REMOVEDIR)
    }

    fn all_names(&self) -> io::Result<Vec<OsString>> {
        let mut budget = Budget {
            entries: usize::MAX,
            bytes: 0,
        };
        self.names(&mut budget)
            .map_err(|_| io::Error::other("a directory could not be read"))
    }

    /// Unlinks `entry`; a directory is opened for its owner instead.
    fn emptied(&self, entry: &OsStr) -> io::Result<Option<Self>> {
        match self.kind(entry) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(Kind::Dir) => {}
            Ok(_) => return self.unlink(&name(entry)?, 0).map(|()| None),
        }
        self.open_up(&name(entry)?)?;
        self.dir(entry).map(Some)
    }

    /// Lets the owner read and write the directory `entry`. A link is an error.
    pub(super) fn open_up(&self, entry: &CStr) -> io::Result<()> {
        // SAFETY: `entry` ends in a zero byte.
        done(unsafe {
            libc::fchmodat(
                self.0.as_raw_fd(),
                entry.as_ptr(),
                0o700,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        })
    }
}

/// A fault in what the copy holds.
pub(super) fn unreadable(e: io::Error) -> Stop {
    unreadable_at(None, e)
}

pub(super) fn unreadable_at(path: Option<&Path>, e: io::Error) -> Stop {
    let why = match e.kind() {
        io::ErrorKind::FileTooLarge => "is too large",
        io::ErrorKind::NotFound => "is missing",
        _ => "is no readable file or directory",
    };
    Stop::refused(path, why)
}
