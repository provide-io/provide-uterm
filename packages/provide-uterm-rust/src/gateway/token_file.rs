// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Keeping resume tokens across a gateway restart.
//!
//! The file is JSON, `{"token": "...", "player_id": 42}`; a bare token, as
//! older gateways wrote it, is read as well. A token is a bearer secret, so the
//! file is only ever readable by its owner, from the moment it exists.

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use provide_telemetry::get_logger;
use serde_json::{Map, Value};

use super::control::ResumeToken;
use super::LOGGER;

/// Bound on the file; a longer one holds no token.
const MAX_TOKEN_FILE_BYTES: u64 = 64 * 1024;

/// Reads a token record as [`TokenFile`] writes it.
#[must_use]
pub fn parse_token_record(raw: &str) -> Option<ResumeToken> {
    let raw = raw.trim();
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(record)) => {
            let token = record.get("token")?.as_str()?;
            let player_id = record.get("player_id").and_then(Value::as_i64);
            ResumeToken::new(token, player_id)
        }
        Ok(_) => None,
        // One bare token: anything with a blank in it is a damaged record.
        Err(_) if raw.starts_with('{') || raw.contains(char::is_whitespace) => None,
        Err(_) => ResumeToken::new(raw, None),
    }
}

/// Where the token of one client is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenFile {
    path: PathBuf,
}

impl TokenFile {
    /// A token kept at exactly `path`.
    #[must_use]
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
        }
    }

    /// The file for an SSH client. A directory, or a path that does not exist
    /// and has no extension, holds one file per key; anything else is the file
    /// itself, shared by every client.
    ///
    /// `None` when the client proved no key and `base` is such a directory:
    /// there is nothing to tell the clients apart by.
    #[must_use]
    pub fn for_fingerprint(base: &Path, fingerprint: Option<&str>) -> Option<Self> {
        let per_key = base.is_dir() || (!base.exists() && base.extension().is_none());
        if !per_key {
            return Some(Self::new(base));
        }
        let name: String = fingerprint?
            .chars()
            .map(|c| match c {
                '+' => '-',
                c if c.is_ascii_alphanumeric() || matches!(c, '=' | '-') => c,
                _ => '_',
            })
            .collect();
        Some(Self::new(&base.join(format!("{name}.token"))))
    }

    /// The file's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The saved token, or `None` when there is none that can be read.
    pub async fn load(&self) -> Option<ResumeToken> {
        self.blocking("read", |path| {
            let mut raw = String::new();
            // Opening a fifo would block, and nothing but a file is a token.
            if !fs::metadata(path)?.is_file() {
                return Err(io::Error::other("not a file"));
            }
            fs::File::open(path)?
                .take(MAX_TOKEN_FILE_BYTES + 1)
                .read_to_string(&mut raw)?;
            let fits = u64::try_from(raw.len()).is_ok_and(|len| len <= MAX_TOKEN_FILE_BYTES);
            Ok(fits.then(|| parse_token_record(&raw)).flatten())
        })
        .await
        .flatten()
    }

    /// Saves `token`, readable by the owner only. A failure is logged: the
    /// session goes on without a saved token.
    pub async fn save(&self, token: &ResumeToken) {
        let mut record = Map::new();
        record.insert("token".to_owned(), token.token().into());
        if let Some(id) = token.player_id() {
            record.insert("player_id".to_owned(), id.into());
        }
        let data = Value::Object(record).to_string();
        self.blocking("write", move |path| write_private(path, data.as_bytes()))
            .await;
    }

    /// Removes the saved token.
    pub async fn delete(&self) {
        self.blocking("delete", |path| fs::remove_file(path)).await;
    }

    async fn blocking<T, F>(&self, what: &'static str, work: F) -> Option<T>
    where
        T: Send + 'static,
        F: FnOnce(&Path) -> io::Result<T> + Send + 'static,
    {
        let path = self.path.clone();
        let done = tokio::task::spawn_blocking(move || work(&path)).await;
        match done.map_err(io::Error::other).and_then(|result| result) {
            Ok(value) => Some(value),
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    get_logger(Some(LOGGER))
                        .warn(&format!("gateway_token_file cannot {what}: {error}"));
                }
                None
            }
        }
    }
}

/// Replaces `path` with a file of mode 0600 in a directory of mode 0700.
///
/// The data goes to a new file that is then renamed over the old one, so the
/// token is never in a file created by someone else or with a looser mode, and
/// a crash leaves the old token whole.
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        builder.mode(0o700).create(directory)?;
        // An existing directory may be looser. Not every directory is ours to
        // tighten; the file's own mode protects the token either way.
        let _ = fs::set_permissions(directory, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    builder.create(directory)?;

    let mut suffix = [0; 8];
    getrandom::getrandom(&mut suffix)?;
    let temporary = directory.join(format!(".token-{}.tmp", hex::encode(suffix)));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let write = || {
        let mut file = options.open(&temporary)?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}
