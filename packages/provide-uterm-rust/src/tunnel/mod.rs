// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The tunnel invite/token lifecycle. Go package `tunnel`.
//!
//! - [`generate_token`]: 32 bytes from the OS CSPRNG, base64url without
//!   padding (`secrets.token_urlsafe(32)`).
//! - [`hash_token`] / [`verify_token`]: the at-rest `BLAKE2b`-256 scheme of
//!   `tunnel/token_hash.py`, so a token issued by any port validates in all.
//! - [`Store`] / [`MemStore`]: token records plus single-use viewer/operator
//!   invites with a TTL clamped to the tunnel's expiry
//!   (`tunnel_invites.py`).

mod store;
mod token;

use thiserror::Error;

pub use store::{
    invite_matches_token_hash, Invite, InvitePair, InviteRecord, InviteRequest, MemStore, Store,
    TokenRecord, INVITE_TTL_S, MAX_ID_BYTES, MAX_PENDING_INVITES,
};
pub use token::{
    blake2b_256_hex, generate_token, hash_token, verify_token, MAX_TOKEN_BYTES, TOKEN_BYTES,
};

#[cfg(test)]
mod tests;

/// A tunnel lifecycle failure.
#[derive(Debug, Error)]
pub enum TunnelError {
    /// The operating system's random source failed.
    #[error("OS random source unavailable: {0}")]
    Random(#[from] getrandom::Error),
    /// An argument is out of range.
    #[error("invalid parameter: {0}")]
    InvalidParameter(&'static str),
    /// [`MAX_PENDING_INVITES`] unexpired invites are already outstanding.
    #[error("too many pending invites")]
    TooManyInvites,
}

/// The role an invite grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// Read-only share participant.
    Viewer,
    /// Read/write share participant.
    Operator,
}

impl Role {
    /// The wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
        }
    }

    /// The role called `name`, matched exactly.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Viewer, Self::Operator]
            .into_iter()
            .find(|role| role.as_str() == name)
    }
}
