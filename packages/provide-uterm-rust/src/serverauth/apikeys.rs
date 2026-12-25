// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! API keys: random tokens, of which only the digest is kept.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use indexmap::IndexMap;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::hub::SharedClock;
use crate::pycompat::strip;
use crate::serverconfig::Secret;

/// What a refused tenant id is answered with.
pub const INVALID_TENANT_MESSAGE: &str =
    "tenant_id is required and must match ^[A-Za-z0-9][A-Za-z0-9_.-]{0,127}$";

/// How many hex digits of the digest make up a key's id.
const KEY_ID_CHARS: usize = 16;

/// How many random bytes a key holds.
const KEY_BYTES: usize = 32;

/// The longest tenant id, in bytes.
const MAX_TENANT_BYTES: usize = 128;

/// The trimmed tenant id, or `None` when it is blank or not a tenant id: an
/// ASCII letter or digit, then up to 127 letters, digits, `_`, `.` and `-`.
#[must_use]
pub fn canonical_tenant_id(tenant_id: &str) -> Option<&str> {
    let text = strip(tenant_id);
    let valid = text.len() <= MAX_TENANT_BYTES
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b));
    valid.then_some(text)
}

/// Why a key could not be created.
#[derive(Debug, thiserror::Error)]
pub enum ApiKeyError {
    /// The tenant id is missing or malformed.
    #[error("{INVALID_TENANT_MESSAGE}")]
    InvalidTenant,
    /// The system gave no randomness.
    #[error("cannot generate an API key: {0}")]
    Random(#[from] getrandom::Error),
}

/// The record of a key. The key itself is not in it, and neither is its
/// digest in the `Debug` form.
#[derive(Clone, PartialEq)]
pub struct ApiKey {
    /// The first 16 hex digits of the digest.
    pub key_id: String,
    /// A label for people.
    pub name: String,
    /// The tenant that owns the key; empty for a key made without one, which
    /// authenticates nobody.
    pub tenant_id: String,
    /// The role names granted.
    pub scopes: BTreeSet<String>,
    /// When it was made, in Unix seconds.
    pub created_at: f64,
    /// When it stops working; `None` for never.
    pub expires_at: Option<f64>,
    /// When it last authenticated a request.
    pub last_used_at: Option<f64>,
    /// Whether it was withdrawn.
    pub revoked: bool,
    digest: [u8; 32],
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiKey")
            .field("key_id", &self.key_id)
            .field("name", &self.name)
            .field("tenant_id", &self.tenant_id)
            .field("scopes", &self.scopes)
            .field("expires_at", &self.expires_at)
            .field("revoked", &self.revoked)
            .finish_non_exhaustive()
    }
}

/// The API keys of a server, in memory, in the order they were made.
pub struct ApiKeyStore {
    clock: SharedClock,
    keys: Mutex<IndexMap<String, ApiKey>>,
}

impl fmt::Debug for ApiKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiKeyStore")
            .field("keys", &self.lock().len())
            .finish_non_exhaustive()
    }
}

impl ApiKeyStore {
    /// An empty store.
    #[must_use]
    pub fn new(clock: SharedClock) -> Self {
        Self {
            clock,
            keys: Mutex::new(IndexMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, IndexMap<String, ApiKey>> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes a key without a tenant. The key is returned once and not kept.
    /// `expires_in_s` of `None` or 0 means it never expires.
    ///
    /// # Errors
    ///
    /// The system gave no randomness.
    pub fn create(
        &self,
        name: &str,
        scopes: BTreeSet<String>,
        expires_in_s: Option<u64>,
    ) -> Result<(Secret, ApiKey), ApiKeyError> {
        self.insert("", name, scopes, expires_in_s)
    }

    /// Makes a key owned by a tenant, otherwise as [`create`](Self::create).
    ///
    /// # Errors
    ///
    /// The tenant id is not one, or the system gave no randomness.
    pub fn create_for_tenant(
        &self,
        tenant_id: &str,
        name: &str,
        scopes: BTreeSet<String>,
        expires_in_s: Option<u64>,
    ) -> Result<(Secret, ApiKey), ApiKeyError> {
        let tenant = canonical_tenant_id(tenant_id).ok_or(ApiKeyError::InvalidTenant)?;
        self.insert(tenant, name, scopes, expires_in_s)
    }

    fn insert(
        &self,
        tenant: &str,
        name: &str,
        scopes: BTreeSet<String>,
        expires_in_s: Option<u64>,
    ) -> Result<(Secret, ApiKey), ApiKeyError> {
        let raw = Secret::new(super::random_token(KEY_BYTES)?);
        let digest: [u8; 32] = Sha256::digest(raw.expose()).into();
        let now = self.clock.wall();
        // A lifetime past 2^52 seconds loses its fraction, which nobody sees.
        #[allow(clippy::cast_precision_loss)]
        let expires_at = expires_in_s.filter(|s| *s > 0).map(|s| now + s as f64);
        let record = ApiKey {
            key_id: hex::encode(digest).chars().take(KEY_ID_CHARS).collect(),
            name: name.to_owned(),
            tenant_id: tenant.to_owned(),
            scopes,
            created_at: now,
            expires_at,
            last_used_at: None,
            revoked: false,
            digest,
        };
        self.lock().insert(record.key_id.clone(), record.clone());
        Ok((raw, record))
    }

    /// The live key `raw_key` is, noting that it was used.
    ///
    /// Digests are compared, and in constant time, so a wrong guess says
    /// nothing about how close it was.
    #[must_use]
    pub fn validate(&self, raw_key: &str) -> Option<ApiKey> {
        let digest: [u8; 32] = Sha256::digest(raw_key).into();
        let now = self.clock.wall();
        let mut keys = self.lock();
        let record = keys.values_mut().find(|key| {
            let live = !key.revoked && key.expires_at.is_none_or(|at| now <= at);
            live && bool::from(key.digest.ct_eq(&digest))
        })?;
        record.last_used_at = Some(now);
        Some(record.clone())
    }

    /// Withdraws a key; whether there is one.
    pub fn revoke(&self, key_id: &str) -> bool {
        let mut keys = self.lock();
        keys.get_mut(key_id).is_some_and(|key| {
            key.revoked = true;
            true
        })
    }

    /// Withdraws a key that belongs to `tenant_id`; whether there is one.
    pub fn revoke_for_tenant(&self, key_id: &str, tenant_id: &str) -> bool {
        let Some(tenant) = canonical_tenant_id(tenant_id) else {
            return false;
        };
        let mut keys = self.lock();
        let key = keys.get_mut(key_id).filter(|key| key.tenant_id == tenant);
        key.is_some_and(|key| {
            key.revoked = true;
            true
        })
    }

    /// Every key, withdrawn ones included.
    #[must_use]
    pub fn list_keys(&self) -> Vec<ApiKey> {
        self.lock().values().cloned().collect()
    }

    /// The live keys of a tenant; none for a malformed tenant id.
    #[must_use]
    pub fn list_keys_for_tenant(&self, tenant_id: &str) -> Vec<ApiKey> {
        let Some(tenant) = canonical_tenant_id(tenant_id) else {
            return Vec::new();
        };
        let keys = self.lock();
        let mine = keys
            .values()
            .filter(|key| !key.revoked && key.tenant_id == tenant);
        mine.cloned().collect()
    }
}
