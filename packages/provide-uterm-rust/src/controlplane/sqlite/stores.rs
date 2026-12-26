// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The stores. Every statement is a constant and every value a parameter.

use rusqlite::{named_params, params, OptionalExtension, Params, Row};

use super::rows as decode;
use super::transaction::SqliteTransaction;
use crate::controlplane::limits::{rows, time, MAX_GRAPHICAL_TARGETS, MAX_PENDING_APPROVALS};
use crate::controlplane::{
    ApprovalRecord, ApprovalState, ApprovalStore, GraphicalTargetRecord, GraphicalTargetStore,
    LeaseRecord, LeaseStore, Result, ResumeTokenRecord, SessionRecord, SessionStore,
    SessionTokenRecord, SshKeyRecord, SshKeyStore, TokenStore,
};

const PENDING_TABLE: &str = "pending approval";
const TARGET_TABLE: &str = "graphical target";

impl SqliteTransaction {
    /// Runs a statement, returning how many rows it changed.
    fn execute(&self, sql: &'static str, params: impl Params) -> Result<usize> {
        Ok(self.connection()?.prepare_cached(sql)?.execute(params)?)
    }

    /// Reads at most one row.
    fn fetch<T>(
        &self,
        sql: &'static str,
        params: impl Params,
        decode: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        Ok(self
            .connection()?
            .prepare_cached(sql)?
            .query_row(params, decode)
            .optional()?)
    }

    /// Reads up to `limit` rows; one more is an error. `?1` is the row cap.
    fn fetch_all<T>(
        &self,
        table: &'static str,
        limit: u32,
        sql: &'static str,
        decode: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut statement = self.connection()?.prepare_cached(sql)?;
        let out = statement
            .query_map([i64::from(limit) + 1], decode)?
            .collect::<rusqlite::Result<Vec<T>>>()?;
        let count = u64::try_from(out.len()).unwrap_or(u64::MAX);
        rows(table, count.saturating_sub(1), limit)?;
        Ok(out)
    }

    /// Counts rows other than `id`.
    fn count_others(&self, sql: &'static str, id: &str) -> Result<u64> {
        let count: Option<i64> = self.fetch(sql, [id], |row| row.get(0))?;
        Ok(count
            .and_then(|count| u64::try_from(count).ok())
            .unwrap_or_default())
    }
}

impl SessionStore for SqliteTransaction {
    fn upsert(&mut self, record: &SessionRecord) -> Result<()> {
        record.validate()?;
        self.execute(
            "INSERT INTO cp_sessions(
                session_id, display_name, connector_type, owner, visibility,
                lifecycle_state, created_at, updated_at, deleted_at
            )
            VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(session_id) DO UPDATE SET
                display_name = excluded.display_name,
                connector_type = excluded.connector_type,
                owner = excluded.owner,
                visibility = excluded.visibility,
                lifecycle_state = excluded.lifecycle_state,
                created_at = excluded.created_at,
                updated_at = excluded.updated_at,
                deleted_at = excluded.deleted_at",
            params![
                record.session_id,
                record.display_name,
                record.connector_type,
                record.owner,
                record.visibility.as_str(),
                record.lifecycle_state.as_str(),
                record.created_at,
                record.updated_at,
                record.deleted_at,
            ],
        )?;
        Ok(())
    }

    fn get(&self, session_id: &str) -> Result<Option<SessionRecord>> {
        self.fetch(
            "SELECT session_id, display_name, connector_type, owner, visibility,
                lifecycle_state, created_at, updated_at, deleted_at
            FROM cp_sessions WHERE session_id = ?",
            [session_id],
            decode::session,
        )
    }

    fn mark_deleted(&mut self, session_id: &str, deleted_at: f64) -> Result<()> {
        time("deleted_at", deleted_at)?;
        self.execute(
            "UPDATE cp_sessions
            SET lifecycle_state = 'deleted', deleted_at = ?1, updated_at = ?1
            WHERE session_id = ?2",
            params![deleted_at, session_id],
        )?;
        Ok(())
    }
}

impl TokenStore for SqliteTransaction {
    fn put_session_token(&mut self, record: &SessionTokenRecord) -> Result<()> {
        record.validate()?;
        self.execute(
            "INSERT INTO cp_session_tokens(
                session_id, token_kind, token_value, created_at, expires_at, revoked_at
            )
            VALUES(?, ?, ?, ?, ?, ?)
            ON CONFLICT(session_id, token_kind) DO UPDATE SET
                token_value = excluded.token_value,
                created_at = excluded.created_at,
                expires_at = excluded.expires_at,
                revoked_at = excluded.revoked_at",
            params![
                record.session_id,
                record.token_kind,
                record.token_value,
                record.created_at,
                record.expires_at,
                record.revoked_at,
            ],
        )?;
        Ok(())
    }

    fn get_session_token(
        &self,
        session_id: &str,
        token_kind: &str,
    ) -> Result<Option<SessionTokenRecord>> {
        self.fetch(
            "SELECT session_id, token_kind, token_value, created_at, expires_at, revoked_at
            FROM cp_session_tokens WHERE session_id = ? AND token_kind = ?",
            [session_id, token_kind],
            decode::session_token,
        )
    }

    fn create_resume_token(&mut self, record: &ResumeTokenRecord) -> Result<()> {
        record.validate()?;
        self.execute(
            "INSERT INTO cp_resume_tokens(
                token_value, session_id, role, created_at, expires_at, was_hijack_owner, revoked_at, holder
            )
            VALUES(?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(token_value) DO UPDATE SET
                session_id = excluded.session_id,
                role = excluded.role,
                created_at = excluded.created_at,
                expires_at = excluded.expires_at,
                was_hijack_owner = excluded.was_hijack_owner,
                revoked_at = excluded.revoked_at,
                holder = excluded.holder",
            params![
                record.token_value,
                record.session_id,
                record.role,
                record.created_at,
                record.expires_at,
                record.was_hijack_owner,
                record.revoked_at,
                record.holder,
            ],
        )?;
        Ok(())
    }

    fn get_resume_token(&self, token_value: &str) -> Result<Option<ResumeTokenRecord>> {
        self.fetch(
            "SELECT token_value, session_id, role, created_at, expires_at, was_hijack_owner, revoked_at, holder
            FROM cp_resume_tokens WHERE token_value = ? AND revoked_at IS NULL",
            [token_value],
            decode::resume_token,
        )
    }

    fn revoke_resume_token(&mut self, token_value: &str, revoked_at: f64) -> Result<()> {
        time("revoked_at", revoked_at)?;
        self.execute(
            "UPDATE cp_resume_tokens SET revoked_at = ? WHERE token_value = ?",
            params![revoked_at, token_value],
        )?;
        Ok(())
    }

    fn consume_resume_token(
        &mut self,
        token_value: &str,
        revoked_at: f64,
    ) -> Result<Option<ResumeTokenRecord>> {
        time("revoked_at", revoked_at)?;
        // One statement, so the check and the revocation cannot be split.
        let consumed = self.fetch(
            "UPDATE cp_resume_tokens SET revoked_at = ? WHERE token_value = ? AND revoked_at IS NULL
            RETURNING token_value, session_id, role, created_at, expires_at, was_hijack_owner, revoked_at, holder",
            params![revoked_at, token_value],
            decode::resume_token,
        )?;
        Ok(consumed.map(|record| ResumeTokenRecord {
            revoked_at: None,
            ..record
        }))
    }
}

impl ApprovalStore for SqliteTransaction {
    fn put_approval(&mut self, record: &ApprovalRecord) -> Result<()> {
        record.validate()?;
        if record.state == ApprovalState::Pending {
            let others = self.count_others(
                "SELECT COUNT(*) FROM cp_approvals WHERE state = 'pending' AND approval_id <> ?",
                &record.approval_id,
            )?;
            rows(PENDING_TABLE, others, MAX_PENDING_APPROVALS)?;
        }
        self.execute(
            "INSERT INTO cp_approvals(
                approval_id, session_id, command, requested_by, state,
                created_at, resolved_at, resolved_by
            )
            VALUES(?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(approval_id) DO UPDATE SET
                session_id = excluded.session_id,
                command = excluded.command,
                requested_by = excluded.requested_by,
                state = excluded.state,
                created_at = excluded.created_at,
                resolved_at = excluded.resolved_at,
                resolved_by = excluded.resolved_by",
            params![
                record.approval_id,
                record.session_id,
                record.command,
                record.requested_by,
                record.state.as_str(),
                record.created_at,
                record.resolved_at,
                record.resolved_by,
            ],
        )?;
        Ok(())
    }

    fn get_approval(&self, approval_id: &str) -> Result<Option<ApprovalRecord>> {
        self.fetch(
            "SELECT approval_id, session_id, command, requested_by, state,
                created_at, resolved_at, resolved_by
            FROM cp_approvals WHERE approval_id = ?",
            [approval_id],
            decode::approval,
        )
    }

    fn list_pending(&self) -> Result<Vec<ApprovalRecord>> {
        self.fetch_all(
            PENDING_TABLE,
            MAX_PENDING_APPROVALS,
            "SELECT approval_id, session_id, command, requested_by, state,
                created_at, resolved_at, resolved_by
            FROM cp_approvals WHERE state = 'pending'
            ORDER BY created_at ASC, approval_id ASC LIMIT ?1",
            decode::approval,
        )
    }
}

impl LeaseStore for SqliteTransaction {
    fn put_lease(&mut self, record: &LeaseRecord) -> Result<()> {
        record.validate()?;
        self.execute(
            "INSERT INTO cp_leases(
                session_id, hijack_id, owner, lease_expires_at, created_at, deleted_at
            )
            VALUES(?, ?, ?, ?, ?, ?)
            ON CONFLICT(session_id) DO UPDATE SET
                hijack_id = excluded.hijack_id,
                owner = excluded.owner,
                lease_expires_at = excluded.lease_expires_at,
                created_at = excluded.created_at,
                deleted_at = excluded.deleted_at",
            params![
                record.session_id,
                record.hijack_id,
                record.owner,
                record.lease_expires_at,
                record.created_at,
                record.deleted_at,
            ],
        )?;
        Ok(())
    }

    fn get_lease(&self, session_id: &str) -> Result<Option<LeaseRecord>> {
        self.fetch(
            "SELECT session_id, hijack_id, owner, lease_expires_at, created_at, deleted_at
            FROM cp_leases WHERE session_id = ? AND deleted_at IS NULL",
            [session_id],
            decode::lease,
        )
    }

    fn clear_lease(&mut self, session_id: &str) -> Result<()> {
        self.execute(
            "UPDATE cp_leases SET deleted_at = ? WHERE session_id = ?",
            params![self.now(), session_id],
        )?;
        Ok(())
    }
}

impl GraphicalTargetStore for SqliteTransaction {
    fn put_graphical_target(&mut self, record: &GraphicalTargetRecord) -> Result<()> {
        record.validate()?;
        let others = self.count_others(
            "SELECT COUNT(*) FROM cp_graphical_targets WHERE target_id <> ?",
            &record.target_id,
        )?;
        rows(TARGET_TABLE, others, MAX_GRAPHICAL_TARGETS)?;
        self.execute(
            "INSERT INTO cp_graphical_targets(
                target_id, tenant_id, display_name, protocol, endpoint, secret,
                width, height, is_system, is_static, ca_secret_ref,
                client_cert_secret_ref, client_key_secret_ref, config,
                created_by, created_at, updated_by, updated_at)
            VALUES(
                :target_id, :tenant_id, :display_name, :protocol, :endpoint, :secret,
                :width, :height, :is_system, :is_static, :ca_secret_ref,
                :client_cert_secret_ref, :client_key_secret_ref, :config,
                :created_by, :created_at, :updated_by, :updated_at)
            ON CONFLICT(target_id) DO UPDATE SET
                tenant_id = excluded.tenant_id,
                display_name = excluded.display_name,
                protocol = excluded.protocol,
                endpoint = excluded.endpoint,
                secret = excluded.secret, -- pragma: allowlist secret
                width = excluded.width,
                height = excluded.height,
                is_system = excluded.is_system,
                is_static = excluded.is_static,
                ca_secret_ref = excluded.ca_secret_ref, -- pragma: allowlist secret
                client_cert_secret_ref = excluded.client_cert_secret_ref, -- pragma: allowlist secret
                client_key_secret_ref = excluded.client_key_secret_ref, -- pragma: allowlist secret
                config = excluded.config,
                created_by = excluded.created_by,
                created_at = excluded.created_at,
                updated_by = excluded.updated_by,
                updated_at = excluded.updated_at",
            named_params! {
                ":target_id": record.target_id,
                ":tenant_id": record.tenant_id,
                ":display_name": record.display_name,
                ":protocol": record.protocol,
                ":endpoint": record.endpoint,
                ":secret": record.secret,
                ":width": record.width,
                ":height": record.height,
                ":is_system": record.is_system,
                ":is_static": record.is_static,
                ":ca_secret_ref": record.ca_secret_ref,
                ":client_cert_secret_ref": record.client_cert_secret_ref,
                ":client_key_secret_ref": record.client_key_secret_ref,
                ":config": record.stored_config(),
                ":created_by": record.created_by,
                ":created_at": record.created_at,
                ":updated_by": record.updated_by,
                ":updated_at": record.updated_at,
            },
        )?;
        Ok(())
    }

    fn get_graphical_target(&self, target_id: &str) -> Result<Option<GraphicalTargetRecord>> {
        self.fetch(
            "SELECT target_id, tenant_id, display_name, protocol, endpoint, secret,
                width, height, is_system, is_static, ca_secret_ref, client_cert_secret_ref,
                client_key_secret_ref, config, created_by, created_at, updated_by, updated_at
            FROM cp_graphical_targets WHERE target_id = ?",
            [target_id],
            decode::graphical_target,
        )
    }

    fn list_graphical_targets(&self) -> Result<Vec<GraphicalTargetRecord>> {
        self.fetch_all(
            TARGET_TABLE,
            MAX_GRAPHICAL_TARGETS,
            "SELECT target_id, tenant_id, display_name, protocol, endpoint, secret,
                width, height, is_system, is_static, ca_secret_ref, client_cert_secret_ref,
                client_key_secret_ref, config, created_by, created_at, updated_by, updated_at
            FROM cp_graphical_targets ORDER BY target_id LIMIT ?1",
            decode::graphical_target,
        )
    }

    fn delete_graphical_target(&mut self, target_id: &str) -> Result<bool> {
        let removed = self.execute(
            "DELETE FROM cp_graphical_targets WHERE target_id = ?",
            [target_id],
        )?;
        Ok(removed > 0)
    }
}

impl SshKeyStore for SqliteTransaction {
    fn add_ssh_key(&mut self, record: &SshKeyRecord) -> Result<bool> {
        record.validate()?;
        let added = self.execute(
            "INSERT INTO cp_ssh_keys(
                fingerprint, public_key, key_type, name, subject_id, tenant_id, role,
                created_at, created_by, last_seen_at, last_used_at, expires_at)
            VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(fingerprint) DO NOTHING",
            params![
                record.fingerprint,
                record.public_key,
                record.key_type,
                record.name,
                record.subject_id,
                record.tenant_id,
                record.role,
                record.created_at,
                record.created_by,
                record.last_seen_at,
                record.last_used_at,
                record.expires_at,
            ],
        )?;
        Ok(added > 0)
    }

    fn update_ssh_key(&mut self, record: &SshKeyRecord) -> Result<bool> {
        record.validate()?;
        let changed = self.execute(
            "UPDATE cp_ssh_keys SET role = ?, last_seen_at = ?, last_used_at = ?
            WHERE fingerprint = ?",
            params![
                record.role,
                record.last_seen_at,
                record.last_used_at,
                record.fingerprint,
            ],
        )?;
        Ok(changed > 0)
    }

    fn get_ssh_key(&self, fingerprint: &str) -> Result<Option<SshKeyRecord>> {
        self.fetch(
            "SELECT fingerprint, public_key, key_type, name, subject_id, tenant_id, role,
                created_at, created_by, last_seen_at, last_used_at, expires_at
            FROM cp_ssh_keys WHERE fingerprint = ?",
            [fingerprint],
            decode::ssh_key,
        )
    }

    fn list_ssh_keys(
        &self,
        tenant_id: Option<&str>,
        subject_id: Option<&str>,
    ) -> Result<Vec<SshKeyRecord>> {
        // `IS` and not `=`: no tenant equals no tenant.
        let mut statement = self.connection()?.prepare_cached(
            "SELECT fingerprint, public_key, key_type, name, subject_id, tenant_id, role,
                created_at, created_by, last_seen_at, last_used_at, expires_at
            FROM cp_ssh_keys WHERE tenant_id IS ?1 AND (?2 IS NULL OR subject_id = ?2)
            ORDER BY created_at, fingerprint",
        )?;
        let rows = statement.query_map([tenant_id, subject_id], decode::ssh_key)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn list_every_ssh_key(&self) -> Result<Vec<SshKeyRecord>> {
        let mut statement = self.connection()?.prepare_cached(
            "SELECT fingerprint, public_key, key_type, name, subject_id, tenant_id, role,
                created_at, created_by, last_seen_at, last_used_at, expires_at
            FROM cp_ssh_keys ORDER BY created_at, fingerprint",
        )?;
        let rows = statement.query_map([], decode::ssh_key)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn count_ssh_keys(&self) -> Result<u64> {
        let sql = "SELECT COUNT(*) FROM cp_ssh_keys";
        let count: Option<i64> = self.fetch(sql, [], |row| row.get(0))?;
        Ok(count.map_or(0, i64::unsigned_abs))
    }

    fn delete_ssh_key(&mut self, fingerprint: &str) -> Result<bool> {
        let sql = "DELETE FROM cp_ssh_keys WHERE fingerprint = ?";
        Ok(self.execute(sql, [fingerprint])? > 0)
    }
}
