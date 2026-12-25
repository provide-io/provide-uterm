// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The SSH host key: a file its owner alone can read, or a new key per run.

use std::fmt;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use russh::keys::{decode_secret_key, key::safe_rng, Algorithm, PrivateKey};
use thiserror::Error;

/// Bound on a key file. The largest RSA keys in use are far below it.
const MAX_KEY_FILE_BYTES: u64 = 64 * 1024;
/// The only mode a host key file may have.
#[cfg(unix)]
const KEY_MODE: u32 = 0o600;

/// Why there is no host key. Messages never contain key material.
#[derive(Debug, Error)]
pub enum HostKeyError {
    /// No such file.
    #[error("SSH host key not found: {}", .0.display())]
    NotFound(PathBuf),
    /// A directory, socket or device.
    #[error("SSH host key path is not a file: {}", .0.display())]
    NotAFile(PathBuf),
    /// Someone but the owner has rights to the file.
    #[error("refusing to load SSH host key with insecure mode {mode:#o} (expected 0o600): {}", .path.display())]
    InsecureMode {
        /// The file.
        path: PathBuf,
        /// Its permission bits.
        mode: u32,
    },
    /// The file belongs to another user.
    #[error("refusing to load SSH host key owned by uid {owner} (current uid {current}): {}", .path.display())]
    ForeignOwner {
        /// The file.
        path: PathBuf,
        /// Whose file it is.
        owner: u32,
        /// Who is running.
        current: u32,
    },
    /// The file could not be read.
    #[error("cannot read SSH host key {}: {source}", .path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
    /// The contents are no unencrypted private key.
    #[error("not a usable SSH private key: {0}")]
    Parse(String),
    /// No key could be generated.
    #[error("cannot generate an SSH host key: {0}")]
    Generate(String),
}

/// The server's private key. `Debug` shows its algorithm only.
#[derive(Clone)]
pub struct HostKey(PrivateKey);

impl fmt::Debug for HostKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HostKey({})", self.0.algorithm())
    }
}

impl HostKey {
    /// A new ed25519 key, never written anywhere.
    ///
    /// # Errors
    ///
    /// When the system has no randomness to give.
    pub fn generate() -> Result<Self, HostKeyError> {
        PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519)
            .map(Self)
            .map_err(|e| HostKeyError::Generate(e.to_string()))
    }

    /// Parses an unencrypted PEM or OpenSSH private key.
    ///
    /// # Errors
    ///
    /// When `pem` is anything else.
    pub fn parse(pem: &str) -> Result<Self, HostKeyError> {
        decode_secret_key(pem, None)
            .map(Self)
            .map_err(|e| HostKeyError::Parse(e.to_string()))
    }

    /// Loads a key file, which must belong to the current user with mode 0600.
    ///
    /// # Errors
    ///
    /// When it does not, or is no unencrypted private key.
    pub fn load(path: &Path) -> Result<Self, HostKeyError> {
        let read_error = |source: io::Error| {
            let path = path.to_owned();
            if source.kind() == io::ErrorKind::NotFound {
                HostKeyError::NotFound(path)
            } else {
                HostKeyError::Read { path, source }
            }
        };
        // Checked before the open, which would block on a fifo, and again on
        // the open file, which is the one that is read.
        check(path, &fs::metadata(path).map_err(read_error)?)?;
        let file = fs::File::open(path).map_err(read_error)?;
        check(path, &file.metadata().map_err(read_error)?)?;
        let mut pem = zeroize::Zeroizing::new(String::new());
        file.take(MAX_KEY_FILE_BYTES)
            .read_to_string(&mut pem)
            .map_err(read_error)?;
        Self::parse(&pem)
    }

    pub(super) fn into_inner(self) -> PrivateKey {
        self.0
    }
}

/// Refuses anything but a file that only the current user has rights to.
fn check(path: &Path, metadata: &fs::Metadata) -> Result<(), HostKeyError> {
    if !metadata.is_file() {
        return Err(HostKeyError::NotAFile(path.to_owned()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let current = rustix::process::getuid().as_raw();
        check_access(path, metadata.mode(), metadata.uid(), current)?;
    }
    Ok(())
}

#[cfg(unix)]
fn check_access(path: &Path, mode: u32, owner: u32, current: u32) -> Result<(), HostKeyError> {
    let path = path.to_owned();
    let mode = mode & 0o777;
    if mode != KEY_MODE {
        return Err(HostKeyError::InsecureMode { path, mode });
    }
    if owner != current {
        return Err(HostKeyError::ForeignOwner {
            path,
            owner,
            current,
        });
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn golden_foreign_owner() {
        let doc = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../provide-uterm-ts/testdata/sshpolicy_golden.json"
        ));
        let doc: serde_json::Value = serde_json::from_str(doc).expect("valid corpus");
        let case = &doc["foreign_owner"];
        let uid = |key: &str| u32::try_from(case[key].as_u64().expect(key)).expect(key);
        let path = Path::new(case["path"].as_str().expect("path"));
        let (owner, current) = (uid("owner_uid"), uid("current_uid"));
        assert_eq!(doc["expected_mode"], KEY_MODE);
        let error = check_access(path, KEY_MODE, owner, current).unwrap_err();
        assert_eq!(Some(error.to_string().as_str()), case["message"].as_str());
        // The file type bits are not permissions.
        assert!(check_access(path, 0o100_600, current, current).is_ok());
    }
}
