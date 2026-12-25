// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The token and one-time invite store.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use super::{generate_token, hash_token, verify_token, Role, TunnelError, MAX_TOKEN_BYTES};

/// Maximum invite lifetime in seconds (`INVITE_TTL_S`).
pub const INVITE_TTL_S: f64 = 300.0;

/// Ceiling on outstanding invites held in memory.
pub const MAX_PENDING_INVITES: usize = 100_000;

/// Longest session or tunnel id accepted when issuing.
pub const MAX_ID_BYTES: usize = 1024;

/// At-rest token state of one tunnel: digests only, never the tokens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TokenRecord {
    /// Digest of the worker token.
    pub worker_token_hash: String,
    /// Digest of the viewer share token.
    pub share_token_hash: String,
    /// Digest of the operator control token.
    pub control_token_hash: String,
    /// Creation time, epoch seconds.
    pub created_at: f64,
    /// Expiry time, epoch seconds.
    pub expires_at: f64,
    /// Source address when IP binding is enabled.
    pub issued_ip: Option<String>,
    /// Tunnel kind.
    pub tunnel_type: String,
    /// Share page to open.
    pub share_page: String,
}

/// A consumed invite: the tunnel token to grant (in plaintext) with its role.
#[derive(Clone, PartialEq)]
pub struct Invite {
    /// Session the invite was for.
    pub session_id: String,
    /// Role granted.
    pub role: Role,
    /// The tunnel token.
    pub tunnel_token: String,
    /// Invite expiry, epoch seconds.
    pub expires_at: f64,
    /// Source address recorded at issue.
    pub issued_ip: Option<String>,
}

impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invite")
            .field("session_id", &self.session_id)
            .field("role", &self.role)
            .field("tunnel_token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("issued_ip", &self.issued_ip)
            .finish()
    }
}

/// A pending invite as stored, keyed by the invite's digest.
#[derive(Clone, Default, PartialEq)]
pub struct InviteRecord {
    /// Session the invite is for.
    pub session_id: String,
    /// `viewer` or `operator`; anything else never redeems.
    pub role: String,
    /// The tunnel token to grant.
    pub tunnel_token: String,
    /// Expiry; a record without one never redeems.
    pub expires_at: Option<f64>,
    /// Source address recorded at issue.
    pub issued_ip: Option<String>,
}

impl fmt::Debug for InviteRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InviteRecord")
            .field("session_id", &self.session_id)
            .field("role", &self.role)
            .field("tunnel_token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Python's `str(value)` for the scalar values a stored field can hold.
fn text(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::Null) => "None".to_owned(),
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Bool(false)) => "False".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

impl InviteRecord {
    /// Read the reference's stored dict, for durable backends.
    #[must_use]
    pub fn from_json(value: &Value) -> Self {
        Self {
            session_id: text(value.get("session_id")),
            role: text(value.get("role")),
            tunnel_token: text(value.get("tunnel_token")),
            expires_at: match value.get("expires_at") {
                Some(Value::Bool(b)) => Some(f64::from(u8::from(*b))),
                other => other.and_then(Value::as_f64),
            },
            issued_ip: value
                .get("issued_ip")
                .filter(|v| !v.is_null())
                .map(|v| text(Some(v))),
        }
    }
}

/// What to issue invites for.
#[derive(Clone, Copy)]
pub struct InviteRequest<'a> {
    /// Session (tunnel) id.
    pub session_id: &'a str,
    /// Token the viewer invite grants.
    pub share_token: &'a str,
    /// Token the operator invite grants.
    pub control_token: &'a str,
    /// When the tunnel itself expires.
    pub tunnel_expires_at: f64,
    /// Current time, epoch seconds.
    pub now: f64,
    /// Source address to record.
    pub issued_ip: Option<&'a str>,
}

/// The two raw invite strings; they exist nowhere else.
#[derive(Clone, PartialEq, Eq)]
pub struct InvitePair {
    /// Redeems as [`Role::Viewer`].
    pub share: String,
    /// Redeems as [`Role::Operator`].
    pub control: String,
}

impl fmt::Debug for InvitePair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InvitePair([REDACTED])")
    }
}

/// Token and invite persistence used by the tunnel routes.
pub trait Store: Send + Sync {
    /// Store or replace a tunnel's token record.
    fn put_token(&self, tunnel_id: &str, record: TokenRecord);
    /// A tunnel's token record.
    fn get_token(&self, tunnel_id: &str) -> Option<TokenRecord>;
    /// Remove and return a tunnel's token record.
    fn delete_token(&self, tunnel_id: &str) -> Option<TokenRecord>;
    /// A snapshot of every record.
    fn list_tokens(&self) -> HashMap<String, TokenRecord>;
    /// Mint single-use viewer and operator invites, storing only their hashes.
    ///
    /// # Errors
    /// [`TunnelError`] for an out-of-range argument, a failed random source, or
    /// too many outstanding invites.
    fn issue_invites(&self, request: InviteRequest<'_>) -> Result<InvitePair, TunnelError>;
    /// Redeem an invite. It is spent even when validation then fails.
    fn consume_invite(&self, invite: &str, session_id: &str, now: f64) -> Option<Invite>;
    /// Drop every pending invite of a session.
    fn discard_invites_for_session(&self, session_id: &str);
    /// Drop every expired invite.
    fn sweep_expired(&self, now: f64);
}

#[derive(Default)]
struct State {
    tokens: HashMap<String, TokenRecord>,
    invites: HashMap<String, InviteRecord>,
}

/// The in-memory [`Store`].
#[derive(Default)]
pub struct MemStore {
    state: Mutex<State>,
}

impl MemStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Every critical section is a single map operation, so a poisoned
        // lock holds consistent data.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Insert a pending invite under its digest, as a durable backend does
    /// when reloading.
    pub fn put_invite(&self, key_hash: impl Into<String>, record: InviteRecord) {
        self.state().invites.insert(key_hash.into(), record);
    }

    /// The digests of the pending invites, sorted.
    #[must_use]
    pub fn invite_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.state().invites.keys().cloned().collect();
        keys.sort();
        keys
    }

    /// A copy of the pending invite stored under `key_hash`.
    #[must_use]
    pub fn invite_record(&self, key_hash: &str) -> Option<InviteRecord> {
        self.state().invites.get(key_hash).cloned()
    }
}

fn expired(record: &InviteRecord, now: f64) -> bool {
    record.expires_at.is_some_and(|at| now > at)
}

impl Store for MemStore {
    fn put_token(&self, tunnel_id: &str, record: TokenRecord) {
        self.state().tokens.insert(tunnel_id.to_owned(), record);
    }

    fn get_token(&self, tunnel_id: &str) -> Option<TokenRecord> {
        self.state().tokens.get(tunnel_id).cloned()
    }

    fn delete_token(&self, tunnel_id: &str) -> Option<TokenRecord> {
        self.state().tokens.remove(tunnel_id)
    }

    fn list_tokens(&self) -> HashMap<String, TokenRecord> {
        self.state().tokens.clone()
    }

    fn issue_invites(&self, request: InviteRequest<'_>) -> Result<InvitePair, TunnelError> {
        if request.session_id.len() > MAX_ID_BYTES {
            return Err(TunnelError::InvalidParameter("session_id too long"));
        }
        if !request.now.is_finite() || !request.tunnel_expires_at.is_finite() {
            return Err(TunnelError::InvalidParameter("time is not finite"));
        }
        let expires_at = request.tunnel_expires_at.min(request.now + INVITE_TTL_S);
        let pair = InvitePair {
            share: generate_token()?,
            control: generate_token()?,
        };
        let mut state = self.state();
        if state.invites.len() + 2 > MAX_PENDING_INVITES {
            state.invites.retain(|_, r| !expired(r, request.now));
            if state.invites.len() + 2 > MAX_PENDING_INVITES {
                return Err(TunnelError::TooManyInvites);
            }
        }
        for (invite, role, token) in [
            (&pair.share, Role::Viewer, request.share_token),
            (&pair.control, Role::Operator, request.control_token),
        ] {
            state.invites.insert(
                hash_token(invite),
                InviteRecord {
                    session_id: request.session_id.to_owned(),
                    role: role.as_str().to_owned(),
                    tunnel_token: token.to_owned(),
                    expires_at: Some(expires_at),
                    issued_ip: request.issued_ip.map(str::to_owned),
                },
            );
        }
        Ok(pair)
    }

    fn consume_invite(&self, invite: &str, session_id: &str, now: f64) -> Option<Invite> {
        let invite = invite.trim();
        if invite.is_empty() || invite.len() > MAX_TOKEN_BYTES {
            return None;
        }
        // Single use: removed before validation, so a failed redemption burns it.
        let record = self.state().invites.remove(&hash_token(invite))?;
        let expires_at = record.expires_at?;
        // Unordered (NaN) fails closed, as does expiry.
        if expires_at.partial_cmp(&now).is_none_or(Ordering::is_lt) {
            return None;
        }
        if record.session_id != session_id {
            return None;
        }
        let role = Role::parse(&record.role)?;
        let tunnel_token = record.tunnel_token.trim();
        if tunnel_token.is_empty() {
            return None;
        }
        Some(Invite {
            session_id: session_id.to_owned(),
            role,
            tunnel_token: tunnel_token.to_owned(),
            expires_at,
            issued_ip: record.issued_ip,
        })
    }

    fn discard_invites_for_session(&self, session_id: &str) {
        self.state()
            .invites
            .retain(|_, r| r.session_id != session_id);
    }

    fn sweep_expired(&self, now: f64) {
        self.state().invites.retain(|_, r| !expired(r, now));
    }
}

/// Whether a consumed invite still matches the tunnel's active token digest.
#[must_use]
pub fn invite_matches_token_hash(invite: &Invite, token_hash: &str) -> bool {
    verify_token(&invite.tunnel_token, token_hash)
}
