// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Files and directories only this process's user can have written.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::Path;

use super::record::RecordError;

/// The largest file read or written. A screen is some tens of KiB; this
/// bounds what a planted file makes the server read at startup.
pub const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// How the name of a file begins that is still being written.
pub(super) const TEMPORARY_PREFIX: &str = ".tmp-";

/// What the store asks of the system, which tests replace to make it fail.
#[derive(Clone, Copy)]
pub(super) struct Disk {
    pub(super) user: fn() -> Option<u32>,
    pub(super) read: fn(&File, &mut Vec<u8>) -> io::Result<()>,
    pub(super) sync: fn(&File) -> io::Result<()>,
    pub(super) rename: fn(&Path, &Path) -> io::Result<()>,
}

impl Default for Disk {
    fn default() -> Self {
        Self {
            user: current_user,
            read: read_bounded,
            sync: File::sync_all,
            rename: |from, to| fs::rename(from, to),
        }
    }
}

/// One byte past the limit is read, so a file that grew is seen to be too
/// large.
fn read_bounded(file: &File, content: &mut Vec<u8>) -> io::Result<()> {
    file.take(MAX_RECORD_BYTES as u64 + 1)
        .read_to_end(content)
        .map(drop)
}

#[cfg(unix)]
#[allow(clippy::unnecessary_wraps)] // there is no user elsewhere
fn current_user() -> Option<u32> {
    Some(rustix::process::geteuid().as_raw())
}

/// Without a user to compare with, nothing is private and all is refused.
#[cfg(not(unix))]
fn current_user() -> Option<u32> {
    None
}

/// The owner and the permission bits.
#[cfg(unix)]
fn owner_and_mode(metadata: &Metadata) -> (Option<u32>, u32) {
    use std::os::unix::fs::MetadataExt as _;
    (Some(metadata.uid()), metadata.mode() & 0o7777)
}

#[cfg(not(unix))]
fn owner_and_mode(_: &Metadata) -> (Option<u32>, u32) {
    (None, 0)
}

/// The name of the error's number, such as `ENOENT`, or its text without one.
pub(super) fn errno_name(error: &io::Error) -> String {
    match error.raw_os_error() {
        None => error.to_string(),
        #[cfg(unix)]
        Some(number) => match nix::errno::Errno::from_raw(number) {
            nix::errno::Errno::UnknownErrno => number.to_string(),
            errno => format!("{errno:?}"),
        },
        #[cfg(not(unix))]
        Some(number) => number.to_string(),
    }
}

/// Why a file or directory was not written.
#[derive(Debug, thiserror::Error)]
pub(super) enum WriteError {
    /// What is there is not ours or not private.
    #[error(transparent)]
    Refused(#[from] RecordError),
    #[error("{}", errno_name(.0))]
    Io(#[from] io::Error),
}

/// Opens without following a link, and without waiting for a writer if a
/// fifo was planted there.
fn open_unfollowed(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    options.open(path)
}

fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))
}

/// There are no modes to set here.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the signature is the one of `chmod`, which can fail"
)]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Makes a directory that is its owner's from the start.
fn create_private_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    fs::create_dir(path)
}

impl Disk {
    /// Whether this process's user owns it.
    fn owns(&self, metadata: &Metadata) -> bool {
        let user = (self.user)();
        user.is_some() && owner_and_mode(metadata).0 == user
    }

    /// The bytes of a regular file this process's user owns.
    ///
    /// What is there is checked once it is open, so nothing can be swapped in
    /// between.
    pub(super) fn read_file(&self, path: &Path) -> Result<Vec<u8>, RecordError> {
        let refuse = |why: &'static str| Err(RecordError(why.into()));
        let failed = |what: &str, error: &io::Error| {
            RecordError(format!("cannot {what}: {}", errno_name(error)).into())
        };
        let file = open_unfollowed(path).map_err(|error| failed("open", &error))?;
        let metadata = file.metadata().map_err(|error| failed("stat", &error))?;
        if !metadata.is_file() {
            return refuse("not a regular file");
        }
        if !self.owns(&metadata) {
            return refuse("owned by another user");
        }
        if metadata.len() > MAX_RECORD_BYTES as u64 {
            return refuse("too large");
        }
        let mut content = Vec::new();
        (self.read)(&file, &mut content).map_err(|error| failed("read", &error))?;
        if content.len() > MAX_RECORD_BYTES {
            return refuse("too large");
        }
        Ok(content)
    }

    /// Replaces `directory/name` as a whole: a failure or a crash leaves the
    /// old file.
    pub(super) fn write_file(
        &self,
        directory: &Path,
        name: &str,
        content: &[u8],
    ) -> io::Result<()> {
        let random = uuid::Uuid::new_v4().simple();
        let temporary = directory.join(format!("{TEMPORARY_PREFIX}{random}"));
        let mut file = create_private(&temporary)?;
        let written = set_mode(&temporary, 0o600)
            .and_then(|()| file.write_all(content))
            .and_then(|()| (self.sync)(&file))
            .and_then(|()| (self.rename)(&temporary, &directory.join(name)));
        drop(file);
        if written.is_err() {
            let _ = fs::remove_file(&temporary);
            return written;
        }
        // Makes the rename last; not every file system can.
        let _ = File::open(directory).and_then(|directory| (self.sync)(&directory));
        Ok(())
    }

    /// Why this is not a directory of this process's user with mode 0700.
    /// `None` within if there is none.
    pub(super) fn check_directory(&self, directory: &Path) -> Result<Option<()>, RecordError> {
        let metadata = match fs::symlink_metadata(directory) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(RecordError(
                    format!("cannot stat: {}", errno_name(&error)).into(),
                ))
            }
        };
        if !metadata.is_dir() || !self.owns(&metadata) {
            return Err(RecordError("not a directory this user owns".into()));
        }
        match owner_and_mode(&metadata).1 {
            0o700 => Ok(Some(())),
            mode => Err(RecordError(format!("mode {mode:04o}, not 0700").into())),
        }
    }

    /// Makes the directory with mode 0700, or refuses the one there. Its
    /// parent must exist.
    pub(super) fn make_directory(&self, directory: &Path) -> Result<(), WriteError> {
        match create_private_directory(directory) {
            // The umask may have taken bits away. If this fails, the check
            // refuses the mode left.
            Ok(()) => drop(set_mode(directory, 0o700)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let refuse = |why: &str| RecordError(format!("{}: {why}", directory.display()).into());
        match self.check_directory(directory) {
            Ok(Some(())) => Ok(()),
            Ok(None) => Err(refuse("cannot stat: ENOENT").into()),
            Err(why) => Err(refuse(&why.0).into()),
        }
    }
}
