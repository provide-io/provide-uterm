// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Opening the database.

use std::path::{Path, PathBuf};

use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::{Connection, OpenFlags};

use super::{migration, BUSY_TIMEOUT};
use crate::controlplane::config::MEMORY_URL;
use crate::controlplane::{ControlPlaneError, Result};

/// Largest string, blob or row `SQLite` will build or return, in bytes. Bounds
/// what a row written by something else can make this process allocate.
const MAX_VALUE_BYTES: i32 = 16 * 1024 * 1024;

/// Whether `value` starts like a `scheme://` URL. One letter is a Windows drive,
/// and with a separator before the colon it is a path.
fn names_a_scheme(value: &str) -> bool {
    value
        .split_once("://")
        .is_some_and(|(scheme, _)| scheme.len() != 1 && !scheme.contains(['/', '\\']))
}

/// Resolves a database URL or filesystem path to a path, or `:memory:`.
///
/// `sqlite://` and `sqlite+aiosqlite://` URLs take their percent-decoded path;
/// anything else is a filesystem path already.
///
/// # Errors
///
/// When it is some other `scheme://` URL, which the reference takes for a path:
/// it then makes directories named after the parts of the URL, its password
/// among them, and starts on an empty database there. When the URL names a
/// host — almost always `sqlite://path` written for `sqlite:///path` — or its
/// path does not decode to UTF-8. The Go port drops the host instead, which
/// turns that typo into a volatile database.
pub fn resolve_database_path(database_url: &str) -> Result<String> {
    if matches!(database_url, MEMORY_URL | "file::memory:") {
        return Ok(MEMORY_URL.to_owned());
    }
    let Some(rest) = database_url
        .split_once(':')
        .filter(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("sqlite") || scheme.eq_ignore_ascii_case("sqlite+aiosqlite")
        })
        .map(|(_, rest)| rest)
    else {
        if names_a_scheme(database_url) {
            return Err(ControlPlaneError::Connection(
                "the database URL is of no kind the sqlite backend opens (use a path or \
                 the 3-slash form, e.g. sqlite:///path/to/db)"
                    .to_owned(),
            ));
        }
        return Ok(database_url.to_owned());
    };
    let before_query = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, raw_path) = match before_query.strip_prefix("//") {
        Some(after) => after.split_at(after.find('/').unwrap_or(after.len())),
        None => ("", before_query),
    };
    let path = percent_decode(raw_path)?;
    if host == MEMORY_URL {
        return Ok(MEMORY_URL.to_owned());
    }
    if is_drive(host) {
        return Ok(format!("{host}{path}"));
    }
    if !host.is_empty() {
        return Err(ControlPlaneError::Connection(
            "sqlite URL has an unsupported host component (use the 3-slash form, \
             e.g. sqlite:///path/to/db)"
                .to_owned(),
        ));
    }
    if matches!(path.as_str(), "" | "/:memory:" | MEMORY_URL) {
        return Ok(MEMORY_URL.to_owned());
    }
    // `sqlite:///C:/db` has the path `/C:/db`; the drive is the root.
    if let Some(inner) = path.strip_prefix('/') {
        let first = inner.split(['/', '\\']).next().unwrap_or_default();
        if is_drive(first) {
            return Ok(inner.to_owned());
        }
    }
    Ok(path)
}

/// Whether `text` is a Windows drive, such as `C:`.
fn is_drive(text: &str) -> bool {
    matches!(text.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic())
}

/// Decodes `%XX` escapes, leaving an incomplete one as written.
fn percent_decode(text: &str) -> Result<String> {
    let hex = |byte: u8| {
        char::from(byte)
            .to_digit(16)
            .and_then(|digit| u8::try_from(digit).ok())
    };
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if let (b'%', [high, low, after @ ..]) = (byte, tail) {
            if let (Some(high), Some(low)) = (hex(*high), hex(*low)) {
                out.push(high << 4 | low);
                rest = after;
                continue;
            }
        }
        out.push(byte);
        rest = tail;
    }
    String::from_utf8(out)
        .map_err(|_| ControlPlaneError::Connection("sqlite URL path is not valid UTF-8".to_owned()))
}

/// Expands a leading `~` to `home`.
///
/// Go and Python expand it only to create the parent directory and then open
/// the literal `~/...`; here both steps use the expanded path.
fn expand_user(path: &str, home: Option<PathBuf>) -> PathBuf {
    match (path.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(path),
    }
}

/// Creates `path` and its missing parents with mode `0755`.
fn create_directories(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o755);
    builder.create(path)
}

/// Makes the database a file of this user alone, as it holds leases and keys, and
/// puts right one that others may use. The files beside it get the mode of the
/// database; those left there may have another.
fn make_private(path: &Path) -> std::io::Result<()> {
    use std::io::ErrorKind;

    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // Never opens one that is there: closing it would give up the locks that
    // this process has on it.
    match options.write(true).create_new(true).open(path) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match crate::fileio::make_private(Path::new(&file)) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// Opens the database, applies the connection settings and refuses a schema
/// this build does not know.
pub(super) fn connect(database_url: &str) -> Result<Connection> {
    let failed = |error: &dyn std::fmt::Display| {
        ControlPlaneError::Connection(format!(
            "failed to initialize sqlite control-plane connection: {error}"
        ))
    };
    let path = resolve_database_path(database_url)?;
    let in_memory = path == MEMORY_URL;
    let connection = if in_memory {
        Connection::open_in_memory()
    } else {
        let path = expand_user(&path, std::env::home_dir());
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            create_directories(parent).map_err(|error| failed(&error))?;
        }
        make_private(&path).map_err(|error| failed(&error))?;
        // No SQLITE_OPEN_URI: a path is a path, never a `file:` URI whose
        // query could pick a VFS or switch locking off.
        Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    }
    .map_err(|error| failed(&opening(&error)))?;
    configure(&connection, in_memory).map_err(|error| failed(&error))?;
    migration::check_version(&connection)?;
    Ok(connection)
}

/// Why a database does not open. The library's own text ends in the path, which
/// the configuration treats as a secret.
fn opening(error: &rusqlite::Error) -> String {
    match error.sqlite_error() {
        Some(code) => format!("unable to open the database: {code}"),
        None => "unable to open the database".to_owned(),
    }
}

fn configure(connection: &Connection, in_memory: bool) -> rusqlite::Result<()> {
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE_BYTES)?;
    // The file may have been written by somebody else: do not let its schema
    // run functions, nor any statement rewrite the schema table.
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    if !in_memory {
        connection.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_a_leading_tilde() {
        let home = || Some(PathBuf::from("/home/ada"));
        assert_eq!(expand_user("~", home()), PathBuf::from("/home/ada"));
        assert_eq!(expand_user("~/x", home()), PathBuf::from("/home/ada/x"));
        assert_eq!(expand_user("~//x", home()), PathBuf::from("/home/ada/x"));
        assert_eq!(expand_user("~bob/x", home()), PathBuf::from("~bob/x"));
        assert_eq!(expand_user("/abs/path", home()), PathBuf::from("/abs/path"));
        assert_eq!(expand_user("~/x", None), PathBuf::from("~/x"));
    }
}
