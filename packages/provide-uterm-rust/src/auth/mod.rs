// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Fingerprints of SSH public keys. Port of `provide.uterm.auth`. Whose key it
//! is, a server knows: see [`crate::gateway::SshGateway`].

use base64::alphabet::STANDARD;
use base64::engine::{general_purpose::GeneralPurposeConfig, GeneralPurpose};
use base64::Engine as _;
use sha2::{Digest, Sha256};
use thiserror::Error;

#[cfg(test)]
mod tests;

/// Canonical padding required, as `b64decode(validate=True)`; unlike this
/// engine's default, Python ignores non-zero trailing bits.
const KEY_BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

/// Largest public key accepted.
pub const MAX_KEY_BYTES: usize = 64 * 1024;

const KEY_PREFIXES: [&str; 4] = ["ssh-", "ecdsa-", "sk-ssh-", "sk-ecdsa-"];

/// A public key that cannot be read.
#[derive(Debug, Error)]
pub enum AuthError {
    /// A text-form key line with no payload.
    #[error("malformed OpenSSH public key line")]
    MalformedKey,
    /// The key payload is not base64.
    #[error("invalid base64 in public key: {0}")]
    InvalidBase64(#[from] base64::DecodeError),
    /// A key over its size cap.
    #[error("public key input too large")]
    TooLarge,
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
