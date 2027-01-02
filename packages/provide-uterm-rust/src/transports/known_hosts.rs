// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! SSH host-key verification against OpenSSH `known_hosts` files.
//!
//! Same rules as Go's `golang.org/x/crypto/ssh/knownhosts`: plain, wildcard,
//! negated, `[host]:port` and hashed patterns, `@revoked` keys rejected for
//! every host, and a malformed file refused as a whole, since the line that
//! does not parse could be a revocation.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use hmac::{Hmac, KeyInit, Mac};
use russh::keys::ssh_key::known_hosts::{Entry, HostPatterns, Marker};
use russh::keys::ssh_key::public::KeyData;
use russh::keys::{HashAlg, PublicKey};
use sha1::Sha1;

use crate::defaults::SSH_REMOTE_PORT;

use super::error::TransportError;

/// Largest accepted `known_hosts` file.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// The host keys a client trusts.
#[derive(Clone, Debug, Default)]
pub struct KnownHosts {
    entries: Vec<Entry>,
}

impl KnownHosts {
    /// Reads and merges `files`.
    ///
    /// # Errors
    /// A file that is missing, unreadable, too large or malformed.
    pub fn load(files: &[PathBuf]) -> Result<Self, TransportError> {
        let mut known = Self::default();
        for file in files {
            let text = read_bounded(file)?;
            let parsed = Self::parse(&text).map_err(|reason| bad_file(file, &reason))?;
            known.entries.extend(parsed.entries);
        }
        Ok(known)
    }

    /// Parses the contents of one file.
    ///
    /// # Errors
    /// The number of the first malformed line, and what is wrong with it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut entries = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let entry = line
                .parse()
                .map_err(|error| format!("line {}: {error}", index.saturating_add(1)))?;
            entries.push(entry);
        }
        Ok(Self { entries })
    }

    /// Checks the key a server presented for `host:port`.
    ///
    /// # Errors
    /// Why the key is not trusted: revoked, different from the recorded one,
    /// or no key recorded for the host.
    pub fn check(&self, host: &str, port: u16, key: &PublicKey) -> Result<(), String> {
        let host = host.to_ascii_lowercase();
        let presented = key.key_data();
        let same = |entry: &&Entry| entry.public_key().key_data() == presented;

        if self.with_marker(Some(Marker::Revoked)).any(|e| same(&e)) {
            return Err(format!("{} is revoked", describe(presented)));
        }
        let mut recorded = self
            .with_marker(None)
            .filter(|entry| matches_host(entry.host_patterns(), &host, port))
            .peekable();
        if recorded.peek().is_none() {
            return Err(format!("no key is known for {host} port {port}"));
        }
        if recorded.any(|e| same(&e)) {
            return Ok(());
        }
        Err(format!(
            "{} does not match the key known for {host} port {port} \
             (possible man-in-the-middle attack)",
            describe(presented)
        ))
    }

    fn with_marker(&self, marker: Option<Marker>) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(move |entry| entry.marker().copied() == marker)
    }
}

fn bad_file(file: &Path, reason: &str) -> TransportError {
    TransportError::invalid(
        "ssh.known_hosts_files",
        format!("{}: {reason}", file.display()),
    )
}

fn read_bounded(file: &Path) -> Result<String, TransportError> {
    let failed = |error: io::Error| match error.kind() {
        io::ErrorKind::InvalidData => bad_file(file, &error.to_string()),
        // Not the caller's mistake: it may be there the next time.
        _ => TransportError::Other(format!("cannot read {}: {error}", file.display())),
    };
    let opened = std::fs::File::open(file).map_err(failed)?;
    let mut text = String::new();
    let read = opened
        .take(MAX_FILE_BYTES.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(failed)?;
    if u64::try_from(read).map_or(true, |read| read > MAX_FILE_BYTES) {
        return Err(bad_file(
            file,
            &format!("larger than {MAX_FILE_BYTES} bytes"),
        ));
    }
    Ok(text)
}

fn describe(key: &KeyData) -> String {
    format!("{} {}", key.algorithm(), key.fingerprint(HashAlg::Sha256))
}

fn matches_host(patterns: &HostPatterns, host: &str, port: u16) -> bool {
    match patterns {
        HostPatterns::Patterns(patterns) => {
            let mut matched = false;
            for pattern in patterns {
                let (negated, pattern) = match pattern.strip_prefix('!') {
                    Some(rest) => (true, rest),
                    None => (false, pattern.as_str()),
                };
                if matches_pattern(pattern, host, port) {
                    if negated {
                        return false;
                    }
                    matched = true;
                }
            }
            matched
        }
        HostPatterns::HashedName { salt, hash } => {
            let name = if port == SSH_REMOTE_PORT {
                host.to_owned()
            } else {
                format!("[{host}]:{port}")
            };
            Hmac::<Sha1>::new_from_slice(salt)
                .is_ok_and(|mac| mac.chain_update(name).verify_slice(hash).is_ok())
        }
    }
}

/// Matches `host-glob` (port 22) or `[host-glob]:port`.
fn matches_pattern(pattern: &str, host: &str, port: u16) -> bool {
    let (glob, pattern_port) = match pattern.strip_prefix('[') {
        None => (pattern, Some(SSH_REMOTE_PORT)),
        Some(rest) => match rest.rsplit_once(']') {
            Some((glob, "")) => (glob, Some(SSH_REMOTE_PORT)),
            Some((glob, suffix)) => (glob, suffix.strip_prefix(':').and_then(|p| p.parse().ok())),
            None => return false,
        },
    };
    pattern_port == Some(port) && glob_match(&glob.to_ascii_lowercase(), host)
}

/// `*` matches any run of characters, `?` exactly one. Backtracks to the last
/// `*` only, so the cost is bounded by the product of the lengths.
fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while let Some(&c) = text.get(t) {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p + 1, t));
                p += 1;
            }
            Some(&want) if want == '?' || want == c => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((after, from)) = star else {
                    return false;
                };
                star = Some((after, from + 1));
                p = after;
                t = from + 1;
            }
        }
    }
    pattern.iter().skip(p).all(|&c| c == '*')
}

#[cfg(test)]
#[path = "tests/known_hosts.rs"]
mod tests;
