// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The backend traits.

use super::{
    ApprovalRecord, AuditHead, EngineCapabilities, GraphicalTargetRecord, LeaseRecord, Result,
    ResumeTokenRecord, SessionRecord, SessionTokenRecord, SshKeyRecord,
};

/// Session lifecycle records. `None` means "absent".
pub trait SessionStore {
    /// Inserts or replaces a session.
    ///
    /// # Errors
    ///
    /// When a field is out of bounds, the transaction is closed, or storage
    /// fails.
    fn upsert(&mut self, record: &SessionRecord) -> Result<()>;
    /// Reads a session.
    ///
    /// # Errors
    ///
    /// When the transaction is closed or storage fails.
    fn get(&self, session_id: &str) -> Result<Option<SessionRecord>>;
    /// Marks a session deleted, keeping its row; a missing session is a no-op.
    ///
    /// # Errors
    ///
    /// When `deleted_at` is not finite, the transaction is closed, or storage
    /// fails.
    fn mark_deleted(&mut self, session_id: &str, deleted_at: f64) -> Result<()>;
}

/// Session tokens and single-use resume tokens.
pub trait TokenStore {
    /// Inserts or replaces the token of one session and kind.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::upsert`].
    fn put_session_token(&mut self, record: &SessionTokenRecord) -> Result<()>;
    /// Reads a session token, revoked or not.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn get_session_token(
        &self,
        session_id: &str,
        token_kind: &str,
    ) -> Result<Option<SessionTokenRecord>>;
    /// Inserts or replaces a resume token.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::upsert`].
    fn create_resume_token(&mut self, record: &ResumeTokenRecord) -> Result<()>;
    /// Reads a resume token; `None` when absent **or** revoked.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn get_resume_token(&self, token_value: &str) -> Result<Option<ResumeTokenRecord>>;
    /// Revokes a resume token; a missing one is a no-op.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::mark_deleted`].
    fn revoke_resume_token(&mut self, token_value: &str, revoked_at: f64) -> Result<()>;
    /// Atomically revokes and returns a token on its first use, `None` on any
    /// later one. The returned record has `revoked_at` unset. Expiry is the
    /// caller's check.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::mark_deleted`].
    fn consume_resume_token(
        &mut self,
        token_value: &str,
        revoked_at: f64,
    ) -> Result<Option<ResumeTokenRecord>>;
}

/// Command-approval records.
pub trait ApprovalStore {
    /// Inserts or replaces an approval.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::upsert`], and when
    /// [`MAX_PENDING_APPROVALS`](super::limits::MAX_PENDING_APPROVALS) others
    /// are already pending.
    fn put_approval(&mut self, record: &ApprovalRecord) -> Result<()>;
    /// Reads an approval.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn get_approval(&self, approval_id: &str) -> Result<Option<ApprovalRecord>>;
    /// Pending approvals ordered by `(created_at, approval_id)`.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`], and when more rows are pending than the limit
    /// allows.
    fn list_pending(&self) -> Result<Vec<ApprovalRecord>>;
}

/// Hijack-lease records.
pub trait LeaseStore {
    /// Inserts or replaces a session's lease.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::upsert`].
    fn put_lease(&mut self, record: &LeaseRecord) -> Result<()>;
    /// Reads a lease; `None` when absent **or** soft-deleted.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn get_lease(&self, session_id: &str) -> Result<Option<LeaseRecord>>;
    /// Clears a lease; a missing one is a no-op.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn clear_lease(&mut self, session_id: &str) -> Result<()>;
}

/// Graphical-target definitions.
///
/// Tenant isolation is **not** enforced here: this is a row layer, and its
/// caller ([`ControlPlaneRegistry`](crate::graphical::ControlPlaneRegistry))
/// already holds a scope derived from the authenticated principal.
pub trait GraphicalTargetStore {
    /// Inserts or replaces a target.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::upsert`], and when
    /// [`MAX_GRAPHICAL_TARGETS`](super::limits::MAX_GRAPHICAL_TARGETS) others
    /// already exist.
    fn put_graphical_target(&mut self, record: &GraphicalTargetRecord) -> Result<()>;
    /// Reads a target.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn get_graphical_target(&self, target_id: &str) -> Result<Option<GraphicalTargetRecord>>;
    /// Every target, ordered by `target_id`.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`], and when there are more rows than the limit
    /// allows.
    fn list_graphical_targets(&self) -> Result<Vec<GraphicalTargetRecord>>;
    /// Deletes a target, reporting whether a row was removed.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn delete_graphical_target(&mut self, target_id: &str) -> Result<bool>;
}

/// The SSH keys that people log in with through a gateway.
///
/// A row layer: tenants, limits and roles are the caller's to enforce.
pub trait SshKeyStore {
    /// Stores a new key; `false`, and nothing is changed, if its fingerprint is
    /// taken.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::upsert`].
    fn add_ssh_key(&mut self, record: &SshKeyRecord) -> Result<bool>;
    /// Stores the role and the times of a key that exists; `false` if it does
    /// not. What a key is and whom it stands for never changes.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::upsert`].
    fn update_ssh_key(&mut self, record: &SshKeyRecord) -> Result<bool>;
    /// Reads a key.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn get_ssh_key(&self, fingerprint: &str) -> Result<Option<SshKeyRecord>>;
    /// The keys of a tenant, or of one subject in it, the oldest first. No
    /// tenant is a tenant of its own here, never a wildcard.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn list_ssh_keys(
        &self,
        tenant_id: Option<&str>,
        subject_id: Option<&str>,
    ) -> Result<Vec<SshKeyRecord>>;
    /// The keys of all tenants and of none, the oldest first.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn list_every_ssh_key(&self) -> Result<Vec<SshKeyRecord>>;
    /// How many keys there are.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn count_ssh_keys(&self) -> Result<u64>;
    /// Deletes a key, reporting whether there was one.
    ///
    /// # Errors
    ///
    /// As [`SessionStore::get`].
    fn delete_ssh_key(&mut self, fingerprint: &str) -> Result<bool>;
}

/// An open control-plane transaction. Dropping it rolls it back.
pub trait Transaction: Send {
    /// Persists the writes. A no-op once closed; the transaction is closed
    /// whether or not the commit succeeds.
    ///
    /// # Errors
    ///
    /// When the commit conflicts or storage fails; nothing was persisted.
    fn commit(&mut self) -> Result<()>;
    /// Discards the writes. A no-op once closed.
    ///
    /// # Errors
    ///
    /// When storage fails.
    fn rollback(&mut self) -> Result<()>;
    /// Whether the transaction was committed or rolled back.
    fn is_closed(&self) -> bool;

    /// The session store.
    fn session_store(&mut self) -> &mut dyn SessionStore;
    /// The token store.
    fn token_store(&mut self) -> &mut dyn TokenStore;
    /// The approval store.
    fn approval_store(&mut self) -> &mut dyn ApprovalStore;
    /// The lease store.
    fn lease_store(&mut self) -> &mut dyn LeaseStore;
    /// The graphical-target store.
    fn graphical_target_store(&mut self) -> &mut dyn GraphicalTargetStore;
    /// The store of SSH keys.
    fn ssh_key_store(&mut self) -> &mut dyn SshKeyStore;
}

/// A control-plane backend. Safe for concurrent use.
///
/// Calls block (the `SQLite` backend does file I/O and serialises
/// transactions); async callers run them on a blocking thread.
pub trait Engine: Send + Sync {
    /// The engine's feature flags.
    fn capabilities(&self) -> EngineCapabilities;
    /// Establishes the connection. Idempotent.
    ///
    /// # Errors
    ///
    /// When the database cannot be opened or its schema is too new.
    fn open(&self) -> Result<()>;
    /// Releases the connection. Idempotent.
    ///
    /// # Errors
    ///
    /// When a transaction holds the connection too long, or closing fails.
    fn close(&self) -> Result<()>;
    /// Opens the connection and brings the schema up to date.
    ///
    /// # Errors
    ///
    /// When the database cannot be opened or migrated.
    fn migrate(&self) -> Result<()>;
    /// Starts a transaction, opening the connection if needed.
    ///
    /// # Errors
    ///
    /// When the database cannot be opened or locked.
    fn begin(&self) -> Result<Box<dyn Transaction>>;
    /// Drops rows whose soft-delete or expiry time is strictly older than
    /// `now - retention_s`, returning how many.
    ///
    /// # Errors
    ///
    /// When `now` is not finite or storage fails.
    fn reap(&self, now: f64, retention_s: u32) -> Result<usize>;
    /// The audit-chain head, or `None` at genesis.
    ///
    /// # Errors
    ///
    /// When storage fails.
    fn audit_head(&self) -> Result<Option<AuditHead>>;
    /// Advances the audit-chain head. A lower or equal `seq` is a no-op, so
    /// the head never moves backwards.
    ///
    /// # Errors
    ///
    /// When `seq` is negative, the hash is over-long, or storage fails.
    fn set_audit_head(&self, seq: i64, record_hash: &str) -> Result<()>;
}
