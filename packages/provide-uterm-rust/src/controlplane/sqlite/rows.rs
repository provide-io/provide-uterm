// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Row decoding. Columns are read by name, so a migration that adds one
//! cannot shift the others.

use rusqlite::types::Type;
use rusqlite::{Error, Row};

use crate::controlplane::{
    ApprovalRecord, ApprovalState, GraphicalTargetRecord, LeaseRecord, LifecycleState,
    ResumeTokenRecord, SessionRecord, SessionTokenRecord, SshKeyRecord, Visibility,
};

/// Reads a column holding one of an enum's spellings.
fn text_enum<T>(
    row: &Row<'_>,
    column: &str,
    parse: impl FnOnce(&str) -> Option<T>,
) -> rusqlite::Result<T> {
    let text: String = row.get(column)?;
    parse(&text).ok_or_else(|| {
        Error::FromSqlConversionFailure(
            row.as_ref().column_index(column).unwrap_or_default(),
            Type::Text,
            format!("unknown {column} value").into(),
        )
    })
}

/// Reads a `0`/`1` column; any other integer is true, as in the other ports.
fn flag(row: &Row<'_>, column: &str) -> rusqlite::Result<bool> {
    Ok(row.get::<_, i64>(column)? != 0)
}

pub(super) fn session(row: &Row<'_>) -> rusqlite::Result<SessionRecord> {
    Ok(SessionRecord {
        session_id: row.get("session_id")?,
        display_name: row.get("display_name")?,
        connector_type: row.get("connector_type")?,
        owner: row.get("owner")?,
        visibility: text_enum(row, "visibility", Visibility::parse)?,
        lifecycle_state: text_enum(row, "lifecycle_state", LifecycleState::parse)?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        deleted_at: row.get("deleted_at")?,
    })
}

pub(super) fn session_token(row: &Row<'_>) -> rusqlite::Result<SessionTokenRecord> {
    Ok(SessionTokenRecord {
        session_id: row.get("session_id")?,
        token_kind: row.get("token_kind")?,
        token_value: row.get("token_value")?,
        created_at: row.get("created_at")?,
        expires_at: row.get("expires_at")?,
        revoked_at: row.get("revoked_at")?,
    })
}

pub(super) fn resume_token(row: &Row<'_>) -> rusqlite::Result<ResumeTokenRecord> {
    Ok(ResumeTokenRecord {
        token_value: row.get("token_value")?,
        session_id: row.get("session_id")?,
        role: row.get("role")?,
        created_at: row.get("created_at")?,
        expires_at: row.get("expires_at")?,
        was_hijack_owner: flag(row, "was_hijack_owner")?,
        revoked_at: row.get("revoked_at")?,
        holder: row.get("holder")?,
    })
}

pub(super) fn approval(row: &Row<'_>) -> rusqlite::Result<ApprovalRecord> {
    Ok(ApprovalRecord {
        approval_id: row.get("approval_id")?,
        session_id: row.get("session_id")?,
        command: row.get("command")?,
        requested_by: row.get("requested_by")?,
        state: text_enum(row, "state", ApprovalState::parse)?,
        created_at: row.get("created_at")?,
        resolved_at: row.get("resolved_at")?,
        resolved_by: row.get("resolved_by")?,
    })
}

pub(super) fn lease(row: &Row<'_>) -> rusqlite::Result<LeaseRecord> {
    Ok(LeaseRecord {
        session_id: row.get("session_id")?,
        hijack_id: row.get("hijack_id")?,
        owner: row.get("owner")?,
        lease_expires_at: row.get("lease_expires_at")?,
        created_at: row.get("created_at")?,
        deleted_at: row.get("deleted_at")?,
    })
}

pub(super) fn graphical_target(row: &Row<'_>) -> rusqlite::Result<GraphicalTargetRecord> {
    Ok(GraphicalTargetRecord {
        target_id: row.get("target_id")?,
        tenant_id: row.get("tenant_id")?,
        display_name: row.get("display_name")?,
        protocol: row.get("protocol")?,
        endpoint: row.get("endpoint")?,
        secret: row.get("secret")?,
        width: row.get("width")?,
        height: row.get("height")?,
        is_system: flag(row, "is_system")?,
        is_static: flag(row, "is_static")?,
        ca_secret_ref: row.get("ca_secret_ref")?,
        client_cert_secret_ref: row.get("client_cert_secret_ref")?,
        client_key_secret_ref: row.get("client_key_secret_ref")?,
        config: row.get("config")?,
        created_by: row.get("created_by")?,
        created_at: row.get("created_at")?,
        updated_by: row.get("updated_by")?,
        updated_at: row.get("updated_at")?,
    })
}

pub(super) fn ssh_key(row: &Row<'_>) -> rusqlite::Result<SshKeyRecord> {
    Ok(SshKeyRecord {
        fingerprint: row.get("fingerprint")?,
        public_key: row.get("public_key")?,
        key_type: row.get("key_type")?,
        name: row.get("name")?,
        subject_id: row.get("subject_id")?,
        tenant_id: row.get("tenant_id")?,
        role: row.get("role")?,
        created_at: row.get("created_at")?,
        created_by: row.get("created_by")?,
        last_seen_at: row.get("last_seen_at")?,
        last_used_at: row.get("last_used_at")?,
        expires_at: row.get("expires_at")?,
    })
}
