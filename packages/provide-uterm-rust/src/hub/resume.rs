// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Resume tokens: how a reconnecting browser proves which session it had (Go
//! `hub/resume.go`).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

use super::clock::SharedClock;
use super::errors::ResumeStoreError;
use super::ext::Role;

/// What a token stands for.
#[derive(Clone, PartialEq)]
pub struct ResumeSession {
    /// The secret itself.
    pub token: String,
    /// The worker the browser was watching.
    pub worker_id: String,
    /// Its role.
    pub role: Role,
    /// Monotonic time of creation.
    pub created_at: f64,
    /// Monotonic time it lapses.
    pub expires_at: f64,
    /// Whether the browser held the session when it disconnected.
    pub was_hijack_owner: bool,
    /// Wall time of creation.
    pub wall_created_at: f64,
    /// Who it was given to; see
    /// [`BrowserSocket::holder`](super::BrowserSocket::holder).
    pub holder: Option<String>,
}

impl fmt::Debug for ResumeSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResumeSession")
            .field("worker_id", &self.worker_id)
            .field("role", &self.role)
            .field("was_hijack_owner", &self.was_hijack_owner)
            .finish_non_exhaustive()
    }
}

/// Keeps resume tokens. The hub calls it without holding any lock.
#[async_trait]
pub trait ResumeTokenStore: Send + Sync {
    /// Mints a token for `holder`.
    ///
    /// # Errors
    /// When the store fails; the browser is then not registered.
    async fn create(
        &self,
        worker_id: &str,
        role: Role,
        ttl_s: f64,
        holder: Option<&str>,
    ) -> Result<String, ResumeStoreError>;

    /// Looks a token up without using it.
    ///
    /// # Errors
    /// When the store fails.
    async fn get(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError>;

    /// Looks a token up and revokes it; only one caller ever succeeds.
    ///
    /// # Errors
    /// When the store fails.
    async fn consume(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError>;

    /// Notes whether the browser held the session when it disconnected.
    ///
    /// # Errors
    /// When the store fails.
    async fn mark_hijack_owner(&self, token: &str, is_owner: bool) -> Result<(), ResumeStoreError>;

    /// Forgets a token.
    ///
    /// # Errors
    /// When the store fails.
    async fn revoke(&self, token: &str) -> Result<(), ResumeStoreError>;
}

/// Keeps tokens in memory. Expired ones are dropped when met and whenever a
/// token is created.
pub struct InMemoryResumeStore {
    tokens: Mutex<HashMap<String, ResumeSession>>,
    clock: SharedClock,
}

impl fmt::Debug for InMemoryResumeStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InMemoryResumeStore")
            .finish_non_exhaustive()
    }
}

impl InMemoryResumeStore {
    /// An empty store.
    #[must_use]
    pub fn new(clock: SharedClock) -> Self {
        Self {
            tokens: Mutex::default(),
            clock,
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, ResumeSession>> {
        self.tokens.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops expired tokens, returning how many.
    pub fn cleanup_expired(&self) -> usize {
        let now = self.clock.monotonic();
        let mut tokens = self.lock();
        let before = tokens.len();
        tokens.retain(|_, session| now <= session.expires_at);
        before - tokens.len()
    }

    /// Number of tokens, expired ones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether there are no tokens.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 256 random bits as unpadded URL-safe base64, as Python's
/// `secrets.token_urlsafe(32)`.
///
/// # Errors
/// When the system has no randomness.
pub(crate) fn new_resume_token() -> Result<String, ResumeStoreError> {
    let mut bytes = [0_u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| ResumeStoreError(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

#[async_trait]
impl ResumeTokenStore for InMemoryResumeStore {
    async fn create(
        &self,
        worker_id: &str,
        role: Role,
        ttl_s: f64,
        holder: Option<&str>,
    ) -> Result<String, ResumeStoreError> {
        self.cleanup_expired();
        let token = new_resume_token()?;
        let now = self.clock.monotonic();
        let session = ResumeSession {
            token: token.clone(),
            worker_id: worker_id.to_owned(),
            role,
            created_at: now,
            expires_at: now + if ttl_s.is_finite() { ttl_s } else { 0.0 },
            was_hijack_owner: false,
            wall_created_at: self.clock.wall(),
            holder: holder.map(str::to_owned),
        };
        self.lock().insert(token.clone(), session);
        Ok(token)
    }

    async fn get(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError> {
        let now = self.clock.monotonic();
        let mut tokens = self.lock();
        if tokens.get(token).is_some_and(|s| now > s.expires_at) {
            tokens.remove(token);
        }
        Ok(tokens.get(token).cloned())
    }

    async fn consume(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError> {
        let now = self.clock.monotonic();
        Ok(self.lock().remove(token).filter(|s| now <= s.expires_at))
    }

    async fn mark_hijack_owner(&self, token: &str, is_owner: bool) -> Result<(), ResumeStoreError> {
        if let Some(session) = self.lock().get_mut(token) {
            session.was_hijack_owner = is_owner;
        }
        Ok(())
    }

    async fn revoke(&self, token: &str) -> Result<(), ResumeStoreError> {
        self.lock().remove(token);
        Ok(())
    }
}
