// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! File I/O helpers for secure recording sinks, BBS screen files and color
//! palettes. Port of `provide.uterm.file_io` / the Go `fileio` package.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ansi::DEFAULT_PALETTE;

/// Default mode of a recording sink.
pub const DEFAULT_FILE_MODE: u32 = 0o600;
/// Default mode of the directory holding recording sinks.
pub const DEFAULT_DIR_MODE: u32 = 0o700;

/// Errors from the file helpers.
#[derive(Debug, thiserror::Error)]
pub enum FileIoError {
    /// An underlying I/O failure.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The recording sink is a fifo, device or other non-regular file.
    #[error("refusing to open non-regular recording sink: {0}")]
    NotRegular(PathBuf),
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
        .custom_flags(libc::O_NOFOLLOW)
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

/// `fchmod` on the open descriptor; a no-op where there are no POSIX modes.
#[cfg(unix)]
fn chmod_file(file: &File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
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
pub fn secure_open_append(path: impl AsRef<Path>) -> Result<File, FileIoError> {
    secure_open_append_mode(path, DEFAULT_FILE_MODE, DEFAULT_DIR_MODE)
}

/// [`secure_open_append`] with explicit file and directory modes.
pub fn secure_open_append_mode(
    path: impl AsRef<Path>,
    mode: u32,
    dir_mode: u32,
) -> Result<File, FileIoError> {
    open_checked(path.as_ref(), mode, dir_mode, File::metadata, chmod_file)
}

/// Loads a `.ans` file (BBS ANSI art) as latin-1: each byte becomes the code
/// point of the same value.
pub fn load_ans(path: impl AsRef<Path>) -> Result<String, FileIoError> {
    Ok(fs::read(path)?.into_iter().map(char::from).collect())
}

/// Loads a UTF-8 text file with universal newlines (`\r\n` and `\r` become
/// `\n`), as Python's `Path.read_text` does. Invalid UTF-8 is an error.
pub fn load_txt(path: impl AsRef<Path>) -> Result<String, FileIoError> {
    let text = fs::read_to_string(path)?;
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

/// Loads a JSON 256-color palette of 16 integers in 0..=255. `None` returns
/// [`DEFAULT_PALETTE`].
pub fn load_palette(path: Option<&Path>) -> Result<[u8; 16], FileIoError> {
    let Some(path) = path else {
        return Ok(DEFAULT_PALETTE);
    };
    let data: Value =
        serde_json::from_slice(&fs::read(path)?).map_err(|_| FileIoError::PaletteShape)?;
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

#[cfg(test)]
mod tests;
