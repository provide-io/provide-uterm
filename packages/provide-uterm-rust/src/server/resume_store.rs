// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Resume tokens in the control plane, whose database outlives the server
//! (Python `bridge/hub/resume.py`, `ControlPlaneResumeStore`).

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;

use crate::controlplane::{ControlPlaneError, Engine, ResumeTokenRecord, TokenStore};
use crate::hub::{
    new_resume_token, ResumeSession, ResumeStoreError, ResumeTokenStore, Role, SharedClock,
};

/// Keeps resume tokens in a control plane.
pub struct ControlPlaneResumeStore {
    engine: Arc<dyn Engine>,
    clock: SharedClock,
}

impl fmt::Debug for ControlPlaneResumeStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ControlPlaneResumeStore")
            .finish_non_exhaustive()
    }
}

impl From<ControlPlaneError> for ResumeStoreError {
    fn from(error: ControlPlaneError) -> Self {
        Self(error.to_string())
    }
}

impl ControlPlaneResumeStore {
    /// A store in `engine`, which is open.
    #[must_use]
    pub fn new(engine: Arc<dyn Engine>, clock: SharedClock) -> Self {
        Self { engine, clock }
    }

    /// Does `work` in a transaction of its own, off the event loop.
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut dyn TokenStore) -> Result<T, ControlPlaneError> + Send + 'static,
    ) -> Result<T, ControlPlaneError> {
        let engine = Arc::clone(&self.engine);
        let done = tokio::task::spawn_blocking(move || {
            let mut change = engine.begin()?;
            // One that is dropped is rolled back.
            let result = work(change.token_store())?;
            change.commit()?;
            Ok(result)
        });
        done.await
            .unwrap_or_else(|error| Err(ControlPlaneError::Connection(error.to_string())))
    }

    /// What `record` stands for, unless it has expired.
    fn session(&self, record: ResumeTokenRecord) -> Option<ResumeSession> {
        let (wall, monotonic) = (self.clock.wall(), self.clock.monotonic());
        if wall > record.expires_at {
            return None;
        }
        Some(ResumeSession {
            role: record.role.parse().ok()?,
            token: record.token_value,
            worker_id: record.session_id,
            created_at: monotonic - (wall - record.created_at).max(0.0),
            expires_at: monotonic + (record.expires_at - wall),
            was_hijack_owner: record.was_hijack_owner,
            wall_created_at: record.created_at,
            holder: record.holder,
        })
    }
}

#[async_trait]
impl ResumeTokenStore for ControlPlaneResumeStore {
    async fn create(
        &self,
        worker_id: &str,
        role: Role,
        ttl_s: f64,
        holder: Option<&str>,
    ) -> Result<String, ResumeStoreError> {
        let token = new_resume_token()?;
        let created_at = self.clock.wall();
        let record = ResumeTokenRecord {
            token_value: token.clone(),
            session_id: worker_id.to_owned(),
            role: role.as_str().to_owned(),
            created_at,
            expires_at: created_at + ttl_s,
            was_hijack_owner: false,
            revoked_at: None,
            holder: holder.map(str::to_owned),
        };
        self.run(move |tokens| tokens.create_resume_token(&record))
            .await?;
        Ok(token)
    }

    async fn get(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError> {
        let token = token.to_owned();
        let found = self.run(move |tokens| tokens.get_resume_token(&token));
        // One that has expired goes with the next sweep.
        Ok(found.await?.and_then(|record| self.session(record)))
    }

    async fn consume(&self, token: &str) -> Result<Option<ResumeSession>, ResumeStoreError> {
        let (token, now) = (token.to_owned(), self.clock.wall());
        let used = self.run(move |tokens| tokens.consume_resume_token(&token, now));
        match used.await {
            Ok(record) => Ok(record.and_then(|record| self.session(record))),
            // Somebody else has just used it.
            Err(ControlPlaneError::Conflict(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    async fn mark_hijack_owner(&self, token: &str, is_owner: bool) -> Result<(), ResumeStoreError> {
        let token = token.to_owned();
        let marked = self.run(move |tokens| {
            let Some(mut record) = tokens.get_resume_token(&token)? else {
                return Ok(());
            };
            record.was_hijack_owner = is_owner;
            tokens.create_resume_token(&record)
        });
        Ok(marked.await?)
    }

    async fn revoke(&self, token: &str) -> Result<(), ResumeStoreError> {
        let (token, now) = (token.to_owned(), self.clock.wall());
        let revoked = self.run(move |tokens| tokens.revoke_resume_token(&token, now));
        Ok(revoked.await?)
    }
}
