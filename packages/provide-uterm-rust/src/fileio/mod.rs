// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! File I/O helpers for secure recording sinks, BBS screen files and color
//! palettes. Port of `provide.uterm.file_io` / the Go `fileio` package.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ansi::DEFAULT_PALETTE;

const LOGGER: &str = "uterm.fileio";

/// Default mode of a recording sink.
pub const DEFAULT_FILE_MODE: u32 = 0o600;
/// Default mode of the directory holding recording sinks.
pub const DEFAULT_DIR_MODE: u32 = 0o700;

/// Largest `.ans` or text file the loaders read.
pub const MAX_TEXT_FILE_BYTES: usize = 16 * 1024 * 1024;
/// Largest palette file the loader reads.
pub const MAX_PALETTE_FILE_BYTES: usize = 64 * 1024;

/// Errors from the file helpers.
#[derive(Debug, thiserror::Error)]
pub enum FileIoError {
    /// An underlying I/O failure.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The recording sink is a fifo, device or other non-regular file.
    #[error("refusing to open non-regular recording sink: {0}")]
    NotRegular(PathBuf),
    /// A file to load is not a regular file.
    #[error("not a regular file: {0}")]
    NotAFile(PathBuf),
    /// The content is larger than the loader accepts.
    #[error("content exceeds {0} bytes")]
    TooLarge(usize),
    /// A text file is not valid UTF-8.
    #[error("text is not valid UTF-8")]
    Utf8,
    /// A file or directory mode has bits outside `0o777`.
    #[error("mode {0:o} is not a permission mode")]
    InvalidMode(u32),
    /// The palette file is not a JSON list of 16 entries.
    #[error("palette map must be a JSON list of 16 integers")]
    PaletteShape,
    /// A palette entry is not an integer in 0..=255.
    #[error("palette map values must be integers in 0..255")]
    PaletteValue,
}

/// Creates the directory and re-tightens it, since the create mode does not
/// apply to a directory that already exists.
#[cfg(unix)]
fn ensure_owner_only_dir(directory: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(directory)?;
    fs::set_permissions(directory, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn ensure_owner_only_dir(directory: &Path, _mode: u32) -> io::Result<()> {
    fs::create_dir_all(directory)
}

#[cfg(unix)]
fn open_sink(path: &Path, mode: u32) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(mode)
        // O_NONBLOCK makes a planted fifo fail instead of hanging the open; it
        // has no effect on the regular files that are accepted.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

/// Without `O_NOFOLLOW` the symlink refusal is a check before the open, as in
/// Python: it stops a planted link but not one swapped in during the call.
#[cfg(not(unix))]
fn open_sink(path: &Path, _mode: u32) -> io::Result<File> {
    if path.is_symlink() {
        return Err(io::Error::other(format!(
            "Refusing to open symlink as a recording sink: {}",
            path.display()
        )));
    }
    OpenOptions::new().append(true).create(true).open(path)
}

/// Puts right a file that holds secrets and that others than its owner may use.
///
/// # Errors
///
/// When there is no such file, or it is somebody else's.
#[cfg(unix)]
pub(crate) fn make_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)?.permissions().mode() & 0o777;
    let private = mode & 0o700;
    if mode == private {
        return Ok(());
    }
    fs::set_permissions(path, fs::Permissions::from_mode(private))
}

/// [`make_private`] if there is such a file. What stays open to others, such as
/// a file of somebody else's, is told in the log.
pub(crate) fn keep_to_owner(path: &Path) {
    match make_private(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            let path = path.display();
            let warning = format!("others_may_use_private_file path={path} error={error}");
            provide_telemetry::get_logger(Some(LOGGER)).warn(&warning);
        }
        _ => {}
    }
}

/// The files have no POSIX modes here.
#[cfg(not(unix))]
pub(crate) fn make_private(path: &Path) -> io::Result<()> {
    fs::metadata(path).map(drop)
}

/// `fchmod` on the open descriptor; a no-op where there are no POSIX modes.
#[cfg(unix)]
fn chmod_file(file: &File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the signature is the one of `fchmod`, which can fail"
)]
fn chmod_file(_file: &File, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Opens with the fd-level checks injectable, so their failures are testable.
fn open_checked(
    path: &Path,
    mode: u32,
    dir_mode: u32,
    stat: fn(&File) -> io::Result<Metadata>,
    chmod: fn(&File, u32) -> io::Result<()>,
) -> Result<File, FileIoError> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    ensure_owner_only_dir(parent, dir_mode)?;
    let file = open_sink(path, mode)?;
    if !stat(&file)?.is_file() {
        return Err(FileIoError::NotRegular(path.to_owned()));
    }
    chmod(&file, mode)?;
    Ok(file)
}

/// Creates or opens `path` for append with owner-only permissions and without
/// following a symlink at the target.
///
/// A pre-existing loose file or directory is re-tightened, the file through
/// its open descriptor. Non-regular targets are refused.
///
/// # Errors
///
/// [`FileIoError`] if the target is a symlink or not a regular file, or on any
/// I/O failure.
pub fn secure_open_append(path: impl AsRef<Path>) -> Result<File, FileIoError> {
    secure_open_append_mode(path, DEFAULT_FILE_MODE, DEFAULT_DIR_MODE)
}

/// [`secure_open_append`] with explicit file and directory modes.
///
/// # Errors
///
/// As [`secure_open_append`], and [`FileIoError::InvalidMode`] for a mode with
/// bits outside `0o777`.
pub fn secure_open_append_mode(
    path: impl AsRef<Path>,
    mode: u32,
    dir_mode: u32,
) -> Result<File, FileIoError> {
    if let Some(bad) = [mode, dir_mode].into_iter().find(|&m| m > 0o777) {
        return Err(FileIoError::InvalidMode(bad));
    }
    open_checked(path.as_ref(), mode, dir_mode, File::metadata, chmod_file)
}

#[cfg(unix)]
fn open_source(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    // O_NONBLOCK: opening a fifo must not wait for a writer.
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_source(path: &Path) -> io::Result<File> {
    File::open(path)
}

fn check_size(data: &[u8], max: usize) -> Result<(), FileIoError> {
    if data.len() > max {
        return Err(FileIoError::TooLarge(max));
    }
    Ok(())
}

/// Reads a regular file of at most `max` bytes.
fn read_bounded(path: &Path, max: usize) -> Result<Vec<u8>, FileIoError> {
    let file = open_source(path)?;
    if !file.metadata()?.is_file() {
        return Err(FileIoError::NotAFile(path.to_owned()));
    }
    let mut data = Vec::new();
    // One byte past the cap tells an oversized file from one that just fits.
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    file.take(limit).read_to_end(&mut data)?;
    check_size(&data, max)?;
    Ok(data)
}

/// Decodes `.ans` content as latin-1: each byte becomes the code point of the
/// same value.
///
/// # Errors
///
/// [`FileIoError::TooLarge`] beyond [`MAX_TEXT_FILE_BYTES`].
pub fn parse_ans(data: &[u8]) -> Result<String, FileIoError> {
    check_size(data, MAX_TEXT_FILE_BYTES)?;
    Ok(data.iter().copied().map(char::from).collect())
}

/// Decodes UTF-8 text with universal newlines (`\r\n` and `\r` become `\n`),
/// as Python's `Path.read_text` does.
///
/// # Errors
///
/// [`FileIoError::TooLarge`] beyond [`MAX_TEXT_FILE_BYTES`], or
/// [`FileIoError::Utf8`].
pub fn parse_txt(data: &[u8]) -> Result<String, FileIoError> {
    check_size(data, MAX_TEXT_FILE_BYTES)?;
    let text = std::str::from_utf8(data).map_err(|_| FileIoError::Utf8)?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// A palette entry: a JSON integer or, since Python's `bool` is an `int`, a
/// boolean.
fn palette_value(value: &Value) -> Option<u8> {
    match value {
        Value::Bool(b) => Some(u8::from(*b)),
        // With arbitrary precision `1.0` keeps its text and fails here.
        Value::Number(n) => n.as_i64().and_then(|i| u8::try_from(i).ok()),
        _ => None,
    }
}

/// Parses a JSON 256-color palette of 16 integers in 0..=255.
///
/// # Errors
///
/// [`FileIoError::TooLarge`] beyond [`MAX_PALETTE_FILE_BYTES`],
/// [`FileIoError::PaletteShape`] or [`FileIoError::PaletteValue`].
pub fn parse_palette(data: &[u8]) -> Result<[u8; 16], FileIoError> {
    check_size(data, MAX_PALETTE_FILE_BYTES)?;
    let data: Value = serde_json::from_slice(data).map_err(|_| FileIoError::PaletteShape)?;
    let entries: &[Value; 16] = data
        .as_array()
        .and_then(|a| a.as_slice().try_into().ok())
        .ok_or(FileIoError::PaletteShape)?;
    let mut palette = [0; 16];
    for (slot, value) in palette.iter_mut().zip(entries) {
        *slot = palette_value(value).ok_or(FileIoError::PaletteValue)?;
    }
    Ok(palette)
}

/// Loads a `.ans` file (BBS ANSI art). See [`parse_ans`].
///
/// # Errors
///
/// [`FileIoError`] if the file cannot be read or is too large.
pub fn load_ans(path: impl AsRef<Path>) -> Result<String, FileIoError> {
    parse_ans(&read_bounded(path.as_ref(), MAX_TEXT_FILE_BYTES)?)
}

/// Loads a UTF-8 text file. See [`parse_txt`].
///
/// # Errors
///
/// [`FileIoError`] if the file cannot be read, is too large or is not UTF-8.
pub fn load_txt(path: impl AsRef<Path>) -> Result<String, FileIoError> {
    parse_txt(&read_bounded(path.as_ref(), MAX_TEXT_FILE_BYTES)?)
}

/// Loads a palette file (see [`parse_palette`]). `None` returns
/// [`DEFAULT_PALETTE`].
///
/// # Errors
///
/// [`FileIoError`] if the file cannot be read or is not a palette.
pub fn load_palette(path: Option<&Path>) -> Result<[u8; 16], FileIoError> {
    match path {
        None => Ok(DEFAULT_PALETTE),
        Some(path) => parse_palette(&read_bounded(path, MAX_PALETTE_FILE_BYTES)?),
    }
}

#[cfg(test)]
mod tests;
