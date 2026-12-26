// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Pluggable SSH-key authentication for gateways. Port of `provide.uterm.auth`
//! (Go package `auth`).
//!
//! It is the boundary between transport (the SSH handshake and public-key
//! fingerprint, owned by provide-uterm) and identity (who the key belongs to,
//! owned by the consuming application). Consumers plug in an [`SshKeyResolver`]
//! mapping a fingerprint to a [`ResolvedIdentity`]; on a hit the identity is
//! threaded downstream in a control-channel identity frame.
//!
//! Trust model: a proxy asserting an identity upstream is pure bearer trust.
//! Upstreams should only opt in when the proxy is under the same operational
//! control; otherwise ignore identity frames and re-authenticate.

mod authorized_keys;

use async_trait::async_trait;
use base64::alphabet::STANDARD;
use base64::engine::{general_purpose::GeneralPurposeConfig, GeneralPurpose};
use base64::Engine as _;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub use authorized_keys::{
    parse_authorized_keys_line, AuthorizedKeyEntry, AuthorizedKeysFileResolver,
};

#[cfg(test)]
mod tests;

/// Canonical padding required, as `b64decode(validate=True)`; unlike this
/// engine's default, Python ignores non-zero trailing bits.
const KEY_BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

/// Largest public key or `authorized_keys` line accepted.
pub const MAX_KEY_BYTES: usize = 64 * 1024;

/// Largest `authorized_keys` file read.
pub const MAX_KEYS_FILE_BYTES: u64 = 16 * 1024 * 1024;

const KEY_PREFIXES: [&str; 4] = ["ssh-", "ecdsa-", "sk-ssh-", "sk-ecdsa-"];

/// An authentication-resolver failure.
#[derive(Debug, Error)]
pub enum AuthError {
    /// A text-form key line with no payload.
    #[error("malformed OpenSSH public key line")]
    MalformedKey,
    /// The key payload is not base64.
    #[error("invalid base64 in public key: {0}")]
    InvalidBase64(#[from] base64::DecodeError),
    /// An `authorized_keys` line with no key type and payload.
    #[error("missing key payload")]
    MissingPayload,
    /// A key or `authorized_keys` file over its size cap.
    #[error("public key input too large")]
    TooLarge,
    /// The `authorized_keys` file exists but cannot be read as UTF-8 text.
    #[error("cannot read authorized_keys: {0}")]
    Io(#[from] std::io::Error),
}

/// An identity resolved from an SSH public key.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedIdentity {
    /// Opaque, consumer-defined identifier such as `player:42`.
    pub subject: String,
    /// Additional attributes.
    pub claims: Map<String, Value>,
    /// The OpenSSH-style `SHA256:` fingerprint that was resolved.
    pub fingerprint: String,
}

/// Maps an SSH public key to an application identity. Called once per inbound
/// SSH connection during public-key auth.
#[async_trait]
pub trait SshKeyResolver: Send + Sync {
    /// `Ok(None)` means "this key is not known": the gateway then falls through
    /// to password auth or rejects.
    async fn resolve(
        &self,
        fingerprint: &str,
        pubkey_blob: &[u8],
        username: &str,
    ) -> Result<Option<ResolvedIdentity>, AuthError>;
}

/// Never resolves anything, so callers can always pass a resolver.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullResolver;

#[async_trait]
impl SshKeyResolver for NullResolver {
    async fn resolve(
        &self,
        _fingerprint: &str,
        _pubkey_blob: &[u8],
        _username: &str,
    ) -> Result<Option<ResolvedIdentity>, AuthError> {
        Ok(None)
    }
}

// `&u8` because that is the signature `split` and `position` call.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_ascii_space(byte: &u8) -> bool {
    matches!(byte, b'\t'..=b'\r' | b' ')
}

/// The SSH wire-format bytes of `blob`: decoded from the OpenSSH text form, or
/// the input when it is already binary, in which every byte counts.
fn binary_pubkey(blob: &[u8]) -> Result<Vec<u8>, AuthError> {
    if blob.len() > MAX_KEY_BYTES {
        return Err(AuthError::TooLarge);
    }
    let start = blob.iter().position(|b| !is_ascii_space(b));
    let end = blob.iter().rposition(|b| !is_ascii_space(b));
    let stripped = match (start, end) {
        (Some(start), Some(end)) => blob.get(start..=end).unwrap_or_default(),
        _ => &[],
    };
    if !KEY_PREFIXES
        .iter()
        .any(|p| stripped.starts_with(p.as_bytes()))
    {
        return Ok(blob.to_vec());
    }
    let payload = stripped
        .split(is_ascii_space)
        .filter(|part| !part.is_empty())
        .nth(1)
        .ok_or(AuthError::MalformedKey)?;
    Ok(KEY_BASE64.decode(payload)?)
}

/// The OpenSSH-style `SHA256:...` fingerprint (as `ssh-keygen -lf` prints it)
/// of a public key in text or binary wire form.
///
/// # Errors
/// [`AuthError`] when a text-form key cannot be parsed.
pub fn fingerprint_from_openssh_blob(blob: &[u8]) -> Result<String, AuthError> {
    let digest = Sha256::digest(binary_pubkey(blob)?);
    let encoded = KEY_BASE64.encode(digest);
    Ok(format!("SHA256:{}", encoded.trim_end_matches('=')))
}
