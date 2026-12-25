// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The volatile in-memory backend.
//!
//! [`begin`](Engine::begin) takes a snapshot and a working copy; commit
//! detects, key by key, whether a row this transaction wrote was changed by
//! somebody else in the meantime, so a lease-acquire race has exactly one
//! winner — the outcome the `SQLite` backend gets by serialising.
//!
//! Two reads follow the `SQLite` backend where the Go and Python memory
//! backends drift from it: marking a session deleted also moves its
//! `updated_at`, and a lease stored with `deleted_at` set reads as absent.

mod state;
mod transaction;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::limits::time;
use super::{AuditHead, Config, Engine, EngineCapabilities, Result, Transaction};
use state::State;
use transaction::MemoryTransaction;

/// State shared by an engine and its transactions.
#[derive(Default)]
struct Shared {
    root: Mutex<Arc<State>>,
}

impl Shared {
    /// The root tables. A panicking holder cannot leave them half-written
    /// (merges happen after every check), so poisoning is ignored.
    fn root(&self) -> MutexGuard<'_, Arc<State>> {
        self.root.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The in-memory engine.
pub struct MemoryEngine {
    capabilities: EngineCapabilities,
    shared: Arc<Shared>,
    audit_head: Mutex<Option<AuditHead>>,
}

impl MemoryEngine {
    /// An empty engine.
    #[must_use]
    // Reason: every engine constructor consumes its configuration.
    #[allow(clippy::needless_pass_by_value)]
    pub fn new(config: Config) -> Self {
        Self {
            capabilities: config.capabilities,
            shared: Arc::default(),
            audit_head: Mutex::default(),
        }
    }

    fn audit(&self) -> MutexGuard<'_, Option<AuditHead>> {
        self.audit_head
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Engine for MemoryEngine {
    fn capabilities(&self) -> EngineCapabilities {
        self.capabilities
    }

    fn open(&self) -> Result<()> {
        Ok(())
    }

    fn close(&self) -> Result<()> {
        Ok(())
    }

    fn migrate(&self) -> Result<()> {
        Ok(())
    }

    fn begin(&self) -> Result<Box<dyn Transaction>> {
        Ok(Box::new(MemoryTransaction::new(Arc::clone(&self.shared))))
    }

    fn reap(&self, now: f64, retention_s: u32) -> Result<usize> {
        time("now", now)?;
        let cutoff = now - f64::from(retention_s);
        let mut root = self.shared.root();
        Ok(Arc::make_mut(&mut root).reap(cutoff))
    }

    fn audit_head(&self) -> Result<Option<AuditHead>> {
        Ok(self.audit().clone())
    }

    fn set_audit_head(&self, seq: i64, record_hash: &str) -> Result<()> {
        AuditHead::validate(seq, record_hash)?;
        let mut head = self.audit();
        if head.as_ref().is_none_or(|head| head.seq < seq) {
            *head = Some(AuditHead {
                seq,
                record_hash: record_hash.to_owned(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
