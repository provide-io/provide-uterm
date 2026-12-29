// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Token minting and at-rest hashing.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use blake2::digest::consts::U32;
use blake2::{Blake2b, Digest};
use subtle::ConstantTimeEq;

use super::TunnelError;

/// Entropy of a generated token: 256 bits.
pub const TOKEN_BYTES: usize = 32;

/// Longest presented token that is even hashed. Minted tokens are 43 bytes.
pub const MAX_TOKEN_BYTES: usize = 4096;

/// A new URL-safe bearer token from the OS CSPRNG.
///
/// # Errors
/// [`TunnelError::Random`] when the OS source fails.
pub fn generate_token() -> Result<String, TunnelError> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::getrandom(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// The `BLAKE2b`-256 hex digest of `data` (unkeyed, 32-byte output).
#[must_use]
pub fn blake2b_256_hex(data: &[u8]) -> String {
    hex::encode(Blake2b::<U32>::digest(data))
}

/// The at-rest form of a token. An absent (empty) token hashes to the empty
/// string, so "no token configured" reads the same as "no match".
#[must_use]
pub fn hash_token(plain: &str) -> String {
    if plain.is_empty() {
        String::new()
    } else {
        blake2b_256_hex(plain.as_bytes())
    }
}

/// Whether `plain` hashes to `stored_hash`, compared in constant time. An empty
/// or oversized token and an empty slot never authenticate.
#[must_use]
pub fn verify_token(plain: &str, stored_hash: &str) -> bool {
    if plain.is_empty() || plain.len() > MAX_TOKEN_BYTES || stored_hash.is_empty() {
        return false;
    }
    hash_token(plain)
        .as_bytes()
        .ct_eq(stored_hash.as_bytes())
        .into()
}
