// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The two keys of an SSH gateway: how they are made and how they are read.
//!
//! One signs the gateway's passes, the other is the SSH host key. They are made
//! once, by `uterm gateway init`: a host key that changes with every start
//! teaches people to ignore the warning about it.

use std::fmt;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use russh::keys::ssh_key::LineEnding;
use russh::keys::{key::safe_rng, Algorithm, HashAlg, PrivateKey};
use thiserror::Error;
use zeroize::Zeroizing;

use crate::serverauth::gateway_pass::{GatewayKeyError, GatewaySigner};

/// The file of the key that signs passes, PKCS #8 in PEM.
pub const PASS_KEY_FILE: &str = "gateway_key.pem";
/// The file of the SSH host key, in OpenSSH's own form.
pub const HOST_KEY_FILE: &str = "ssh_host_ed25519_key";

const MAX_FILE_BYTES: u64 = 64 * 1024;

/// Why a gateway has no keys. Never says what is in a file.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum KeyFileError {
    /// A file that is there already, and stays as it is.
    #[error("{} is there already, and stays as it is", .0.display())]
    Exists(PathBuf),
    /// A file or directory that cannot be used.
    #[error("{}: {source}", .path.display())]
    Io {
        /// Which.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// A directory, socket or device.
    #[error("{} is not a file", .0.display())]
    NotAFile(PathBuf),
    /// Others than its owner can reach it.
    #[error("{} can be read by others: chmod 600 {}", .0.display(), .0.display())]
    Open(PathBuf),
    /// Larger than any key.
    #[error("{} is too large for a key", .0.display())]
    TooLarge(PathBuf),
    /// The file does not hold the key it should.
    #[error("{} {holds}", .path.display())]
    Content {
        /// Which.
        path: PathBuf,
        /// What is wrong with it.
        holds: &'static str,
    },
    /// The system made no key.
    #[error("cannot make a key")]
    Generate,
}

/// Signs passes, and tells the SSH client that it is at the right gateway.
pub struct GatewayKeys {
    pub(super) signer: GatewaySigner,
    pub(super) host_key: PrivateKey,
}

impl fmt::Debug for GatewayKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GatewayKeys")
            .field("host_key", &self.host_key_fingerprint())
            .finish_non_exhaustive()
    }
}

impl GatewayKeys {
    fn generate() -> Result<Self, KeyFileError> {
        let signer = GatewaySigner::generate().map_err(|_| KeyFileError::Generate)?;
        let host_key = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519)
            .map_err(|_| KeyFileError::Generate)?;
        Ok(Self { signer, host_key })
    }

    /// Makes both keys in `directory`, which is made as well if it is not there.
    /// Writes to nothing that is.
    ///
    /// # Errors
    ///
    /// When either file is there already, or cannot be written. Then neither is
    /// left behind.
    pub fn create(directory: &Path) -> Result<Self, KeyFileError> {
        let keys = Self::generate()?;
        let pass_pem = keys.signer.to_pem().map_err(|_| KeyFileError::Generate)?;
        let host_pem = keys.host_key.to_openssh(LineEnding::LF);
        let host_pem = host_pem.map_err(|_| KeyFileError::Generate)?;
        make_directory(directory).map_err(|source| failure(directory, source))?;
        let first = directory.join(PASS_KEY_FILE);
        write_new(&first, pass_pem.as_bytes())?;
        write_new(&directory.join(HOST_KEY_FILE), host_pem.as_bytes()).inspect_err(|_| {
            // Half a gateway would stand in the way of the next attempt.
            let _ = fs::remove_file(&first);
        })?;
        Ok(keys)
    }

    /// Reads both keys from `directory`.
    ///
    /// # Errors
    ///
    /// When a file is not there, can be read by others or holds another key.
    pub fn load(directory: &Path) -> Result<Self, KeyFileError> {
        let pass_file = directory.join(PASS_KEY_FILE);
        let host_file = directory.join(HOST_KEY_FILE);
        let pass_pem = read_private(&pass_file)?;
        let host_pem = read_private(&host_file)?;
        let signer = GatewaySigner::from_pem(&String::from_utf8_lossy(&pass_pem));
        let signer = signer.map_err(|error| KeyFileError::Content {
            path: pass_file,
            holds: match error {
                GatewayKeyError::NotPem => "holds no private key without a passphrase",
                GatewayKeyError::NotP256 => "must hold a P-256 key",
            },
        })?;
        let content = |holds| KeyFileError::Content {
            path: host_file.clone(),
            holds,
        };
        let host_key = PrivateKey::from_openssh(host_pem.as_slice());
        let host_key = host_key.ok().filter(|key| !key.is_encrypted());
        let host_key =
            host_key.ok_or(content("holds no OpenSSH private key without a passphrase"))?;
        if host_key.algorithm() != Algorithm::Ed25519 {
            return Err(content("must hold an Ed25519 key"));
        }
        Ok(Self { signer, host_key })
    }

    /// What the server's configuration holds of the first key.
    ///
    /// # Errors
    ///
    /// When it cannot be written as text.
    pub fn public_pem(&self) -> Result<String, GatewayKeyError> {
        self.signer.public_pem()
    }

    /// What a `known_hosts` holds of the second, after the name of the host.
    ///
    /// # Errors
    ///
    /// When it cannot be written as text.
    pub fn host_key_line(&self) -> Result<String, KeyFileError> {
        let mut key = self.host_key.public_key().clone();
        key.set_comment("");
        let line = key.to_openssh().map_err(|_| KeyFileError::Generate)?;
        Ok(line.trim_end().to_owned())
    }

    /// The fingerprint of the host key, which an SSH client shows.
    #[must_use]
    pub fn host_key_fingerprint(&self) -> String {
        self.host_key.fingerprint(HashAlg::Sha256).to_string()
    }
}

fn failure(path: &Path, source: io::Error) -> KeyFileError {
    let path = path.to_owned();
    if source.kind() == io::ErrorKind::AlreadyExists {
        KeyFileError::Exists(path)
    } else {
        KeyFileError::Io { path, source }
    }
}

/// Makes `directory` for its owner alone, unless it is there.
fn make_directory(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.recursive(true).create(directory)
}

/// Neither a file nor a link that is already there is written to.
fn write_new(path: &Path, content: &[u8]) -> Result<(), KeyFileError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|source| failure(path, source))?;
    file.write_all(content)
        .map_err(|source| failure(path, source))
        .inspect_err(|_| {
            let _ = fs::remove_file(path);
        })
}

fn read_private(path: &Path) -> Result<Zeroizing<Vec<u8>>, KeyFileError> {
    let failed = |source| failure(path, source);
    // Asked before the open, which would wait at a pipe, and again of the open
    // file, which is the one that is read.
    check(path, &fs::metadata(path).map_err(failed)?)?;
    let mut file = fs::File::open(path).map_err(failed)?;
    check(path, &file.metadata().map_err(failed)?)?;
    let mut content = Zeroizing::new(Vec::new());
    file.read_to_end(&mut content).map_err(failed)?;
    Ok(content)
}

fn check(path: &Path, found: &fs::Metadata) -> Result<(), KeyFileError> {
    if !found.is_file() {
        return Err(KeyFileError::NotAFile(path.to_owned()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if found.permissions().mode() & 0o077 != 0 {
            return Err(KeyFileError::Open(path.to_owned()));
        }
    }
    if found.len() > MAX_FILE_BYTES {
        return Err(KeyFileError::TooLarge(path.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
#[path = "key_files_tests.rs"]
mod tests;
