// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! A snapshot-isolated transaction and its stores.

use std::cmp::Ordering;
use std::sync::Arc;

use super::state::State;
use super::Shared;
use crate::controlplane::limits::{rows, time, MAX_GRAPHICAL_TARGETS, MAX_PENDING_APPROVALS};
use crate::controlplane::{
    ApprovalRecord, ApprovalState, ApprovalStore, ControlPlaneError, GraphicalTargetRecord,
    GraphicalTargetStore, LeaseRecord, LeaseStore, LifecycleState, Result, ResumeTokenRecord,
    SessionRecord, SessionStore, SessionTokenRecord, SshKeyRecord, SshKeyStore, TokenStore,
    Transaction,
};

/// The tables as they were at begin, and as this transaction left them.
struct Copies {
    snapshot: Arc<State>,
    working: Arc<State>,
}

/// An open in-memory transaction; `copies` is taken when it closes.
pub(super) struct MemoryTransaction {
    shared: Arc<Shared>,
    copies: Option<Copies>,
}

impl MemoryTransaction {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        let snapshot = Arc::clone(&shared.root());
        let copies = Some(Copies {
            working: Arc::clone(&snapshot),
            snapshot,
        });
        Self { shared, copies }
    }

    fn read(&self) -> Result<&State> {
        self.copies
            .as_ref()
            .map(|copies| copies.working.as_ref())
            .ok_or(ControlPlaneError::Closed)
    }

    /// The working copy, cloned from the snapshot on the first write.
    fn write(&mut self) -> Result<&mut State> {
        self.copies
            .as_mut()
            .map(|copies| Arc::make_mut(&mut copies.working))
            .ok_or(ControlPlaneError::Closed)
    }
}

impl Transaction for MemoryTransaction {
    fn commit(&mut self) -> Result<()> {
        let Some(Copies { snapshot, working }) = self.copies.take() else {
            return Ok(());
        };
        let mut root = self.shared.root();
        if root.conflicts(&snapshot, &working) {
            return Err(ControlPlaneError::Conflict(
                "memory control-plane transaction conflicts with a concurrent commit".to_owned(),
            ));
        }
        Arc::make_mut(&mut root).merge(&snapshot, &working);
        Ok(())
    }

    fn rollback(&mut self) -> Result<()> {
        self.copies = None;
        Ok(())
    }

    fn is_closed(&self) -> bool {
        self.copies.is_none()
    }

    fn session_store(&mut self) -> &mut dyn SessionStore {
        self
    }

    fn token_store(&mut self) -> &mut dyn TokenStore {
        self
    }

    fn approval_store(&mut self) -> &mut dyn ApprovalStore {
        self
    }

    fn lease_store(&mut self) -> &mut dyn LeaseStore {
        self
    }

    fn graphical_target_store(&mut self) -> &mut dyn GraphicalTargetStore {
        self
    }

    fn ssh_key_store(&mut self) -> &mut dyn SshKeyStore {
        self
    }
}

/// A table length as the limit checks count it.
fn count(rows: usize) -> u64 {
    u64::try_from(rows).unwrap_or(u64::MAX)
}

impl SessionStore for MemoryTransaction {
    fn upsert(&mut self, record: &SessionRecord) -> Result<()> {
        record.validate()?;
        self.write()?
            .sessions
            .insert(record.session_id.clone(), record.clone());
        Ok(())
    }

    fn get(&self, session_id: &str) -> Result<Option<SessionRecord>> {
        Ok(self.read()?.sessions.get(session_id).cloned())
    }

    fn mark_deleted(&mut self, session_id: &str, deleted_at: f64) -> Result<()> {
        time("deleted_at", deleted_at)?;
        if let Some(row) = self.write()?.sessions.get_mut(session_id) {
            row.deleted_at = Some(deleted_at);
            row.updated_at = deleted_at;
            row.lifecycle_state = LifecycleState::Deleted;
        }
        Ok(())
    }
}

impl TokenStore for MemoryTransaction {
    fn put_session_token(&mut self, record: &SessionTokenRecord) -> Result<()> {
        record.validate()?;
        let key = (record.session_id.clone(), record.token_kind.clone());
        self.write()?.session_tokens.insert(key, record.clone());
        Ok(())
    }

    fn get_session_token(
        &self,
        session_id: &str,
        token_kind: &str,
    ) -> Result<Option<SessionTokenRecord>> {
        let key = (session_id.to_owned(), token_kind.to_owned());
        Ok(self.read()?.session_tokens.get(&key).cloned())
    }

    fn create_resume_token(&mut self, record: &ResumeTokenRecord) -> Result<()> {
        record.validate()?;
        self.write()?
            .resume_tokens
            .insert(record.token_value.clone(), record.clone());
        Ok(())
    }

    fn get_resume_token(&self, token_value: &str) -> Result<Option<ResumeTokenRecord>> {
        let row = self.read()?.resume_tokens.get(token_value);
        Ok(row.filter(|row| row.revoked_at.is_none()).cloned())
    }

    fn revoke_resume_token(&mut self, token_value: &str, revoked_at: f64) -> Result<()> {
        time("revoked_at", revoked_at)?;
        if let Some(row) = self.write()?.resume_tokens.get_mut(token_value) {
            row.revoked_at = Some(revoked_at);
        }
        Ok(())
    }

    fn consume_resume_token(
        &mut self,
        token_value: &str,
        revoked_at: f64,
    ) -> Result<Option<ResumeTokenRecord>> {
        time("revoked_at", revoked_at)?;
        let live = self.get_resume_token(token_value)?;
        if live.is_some() {
            self.revoke_resume_token(token_value, revoked_at)?;
        }
        Ok(live)
    }
}

impl ApprovalStore for MemoryTransaction {
    fn put_approval(&mut self, record: &ApprovalRecord) -> Result<()> {
        record.validate()?;
        let approvals = &mut self.write()?.approvals;
        if record.state == ApprovalState::Pending {
            let others = approvals.values().filter(|row| {
                row.state == ApprovalState::Pending && row.approval_id != record.approval_id
            });
            rows(
                "pending approval",
                count(others.count()),
                MAX_PENDING_APPROVALS,
            )?;
        }
        approvals.insert(record.approval_id.clone(), record.clone());
        Ok(())
    }

    fn get_approval(&self, approval_id: &str) -> Result<Option<ApprovalRecord>> {
        Ok(self.read()?.approvals.get(approval_id).cloned())
    }

    fn list_pending(&self) -> Result<Vec<ApprovalRecord>> {
        // The table iterates by approval_id and the sort is stable, which
        // makes the id the tie-break.
        let mut pending: Vec<_> = self
            .read()?
            .approvals
            .values()
            .filter(|row| row.state == ApprovalState::Pending)
            .cloned()
            .collect();
        pending.sort_by(|a, b| {
            a.created_at
                .partial_cmp(&b.created_at)
                .unwrap_or(Ordering::Equal)
        });
        Ok(pending)
    }
}

impl LeaseStore for MemoryTransaction {
    fn put_lease(&mut self, record: &LeaseRecord) -> Result<()> {
        record.validate()?;
        self.write()?
            .leases
            .insert(record.session_id.clone(), record.clone());
        Ok(())
    }

    fn get_lease(&self, session_id: &str) -> Result<Option<LeaseRecord>> {
        let row = self.read()?.leases.get(session_id);
        Ok(row.filter(|row| row.deleted_at.is_none()).cloned())
    }

    fn clear_lease(&mut self, session_id: &str) -> Result<()> {
        self.write()?.leases.remove(session_id);
        Ok(())
    }
}

impl GraphicalTargetStore for MemoryTransaction {
    fn put_graphical_target(&mut self, record: &GraphicalTargetRecord) -> Result<()> {
        record.validate()?;
        let targets = &mut self.write()?.graphical_targets;
        if !targets.contains_key(&record.target_id) {
            rows(
                "graphical target",
                count(targets.len()),
                MAX_GRAPHICAL_TARGETS,
            )?;
        }
        let mut row = record.clone();
        record.stored_config().clone_into(&mut row.config);
        targets.insert(row.target_id.clone(), row);
        Ok(())
    }

    fn get_graphical_target(&self, target_id: &str) -> Result<Option<GraphicalTargetRecord>> {
        Ok(self.read()?.graphical_targets.get(target_id).cloned())
    }

    fn list_graphical_targets(&self) -> Result<Vec<GraphicalTargetRecord>> {
        Ok(self.read()?.graphical_targets.values().cloned().collect())
    }

    fn delete_graphical_target(&mut self, target_id: &str) -> Result<bool> {
        Ok(self.write()?.graphical_targets.remove(target_id).is_some())
    }
}

impl SshKeyStore for MemoryTransaction {
    fn add_ssh_key(&mut self, record: &SshKeyRecord) -> Result<bool> {
        record.validate()?;
        if self.read()?.ssh_keys.contains_key(&record.fingerprint) {
            return Ok(false);
        }
        let keys = &mut self.write()?.ssh_keys;
        keys.insert(record.fingerprint.clone(), record.clone());
        Ok(true)
    }

    fn update_ssh_key(&mut self, record: &SshKeyRecord) -> Result<bool> {
        record.validate()?;
        let Some(stored) = self.write()?.ssh_keys.get_mut(&record.fingerprint) else {
            return Ok(false);
        };
        record.role.clone_into(&mut stored.role);
        stored.last_seen_at = record.last_seen_at;
        stored.last_used_at = record.last_used_at;
        Ok(true)
    }

    fn get_ssh_key(&self, fingerprint: &str) -> Result<Option<SshKeyRecord>> {
        Ok(self.read()?.ssh_keys.get(fingerprint).cloned())
    }

    fn list_ssh_keys(
        &self,
        tenant_id: Option<&str>,
        subject_id: Option<&str>,
    ) -> Result<Vec<SshKeyRecord>> {
        let is_theirs = |row: &&SshKeyRecord| {
            row.tenant_id.as_deref() == tenant_id
                && subject_id.is_none_or(|subject| row.subject_id == subject)
        };
        let rows = self.read()?.ssh_keys.values().filter(is_theirs);
        Ok(oldest_first(rows))
    }

    fn list_every_ssh_key(&self) -> Result<Vec<SshKeyRecord>> {
        Ok(oldest_first(self.read()?.ssh_keys.values()))
    }

    fn count_ssh_keys(&self) -> Result<u64> {
        Ok(count(self.read()?.ssh_keys.len()))
    }

    fn delete_ssh_key(&mut self, fingerprint: &str) -> Result<bool> {
        Ok(self.write()?.ssh_keys.remove(fingerprint).is_some())
    }
}

/// As for the approvals: the table iterates by fingerprint, which breaks a tie.
fn oldest_first<'a>(rows: impl Iterator<Item = &'a SshKeyRecord>) -> Vec<SshKeyRecord> {
    let mut keys: Vec<_> = rows.cloned().collect();
    keys.sort_by(|a, b| a.created_at.total_cmp(&b.created_at));
    keys
}
