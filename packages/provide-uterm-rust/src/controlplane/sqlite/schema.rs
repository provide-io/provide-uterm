// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The versioned schema.
//!
//! `SQLite` records each `CREATE` statement's exact text, so these are kept
//! byte-identical to the Python source: a database this port creates cannot be
//! told from one Python creates.

/// The bookkeeping table, created before the first migration runs; its
/// single-line text is what every port leaves in `sqlite_master`.
pub(super) const VERSION_TABLE: &str =
    "CREATE TABLE IF NOT EXISTS cp_schema_version (version INTEGER PRIMARY KEY, applied_at REAL NOT NULL)";

/// Sessions, tokens, approvals and leases.
const V1: &str = "
CREATE TABLE IF NOT EXISTS cp_schema_version (
    version INTEGER PRIMARY KEY,
    applied_at REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS cp_sessions (
    session_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    connector_type TEXT NOT NULL,
    owner TEXT,
    visibility TEXT NOT NULL,
    lifecycle_state TEXT NOT NULL,
    created_at REAL NOT NULL,
    updated_at REAL NOT NULL,
    deleted_at REAL
);

CREATE TABLE IF NOT EXISTS cp_session_tokens (
    session_id TEXT NOT NULL,
    token_kind TEXT NOT NULL,
    token_value TEXT NOT NULL,
    created_at REAL NOT NULL,
    expires_at REAL,
    revoked_at REAL,
    PRIMARY KEY (session_id, token_kind)
);

CREATE TABLE IF NOT EXISTS cp_resume_tokens (
    token_value TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    role TEXT NOT NULL,
    created_at REAL NOT NULL,
    expires_at REAL NOT NULL,
    was_hijack_owner INTEGER NOT NULL DEFAULT 0,
    revoked_at REAL
);

CREATE TABLE IF NOT EXISTS cp_approvals (
    approval_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    command TEXT NOT NULL,
    requested_by TEXT,
    state TEXT NOT NULL,
    created_at REAL NOT NULL,
    resolved_at REAL,
    resolved_by TEXT
);

CREATE TABLE IF NOT EXISTS cp_leases (
    session_id TEXT PRIMARY KEY,
    hijack_id TEXT NOT NULL,
    owner TEXT NOT NULL,
    lease_expires_at REAL NOT NULL,
    created_at REAL NOT NULL,
    deleted_at REAL
);
";

/// The audit-chain head.
const V2: &str = "
CREATE TABLE IF NOT EXISTS cp_audit_head (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    seq INTEGER NOT NULL,
    record_hash TEXT NOT NULL,
    updated_at REAL NOT NULL
);
";

/// Graphical targets.
const V3: &str = "
CREATE TABLE IF NOT EXISTS cp_graphical_targets (
    target_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    protocol TEXT NOT NULL,
    endpoint TEXT,
    secret TEXT,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    is_system INTEGER NOT NULL DEFAULT 0,
    is_static INTEGER NOT NULL DEFAULT 0,
    ca_secret_ref TEXT,
    client_cert_secret_ref TEXT,
    client_key_secret_ref TEXT,
    config TEXT NOT NULL DEFAULT '{}',
    created_by TEXT,
    created_at REAL NOT NULL,
    updated_by TEXT,
    updated_at REAL
);

CREATE INDEX IF NOT EXISTS ix_cp_graphical_targets_tenant
    ON cp_graphical_targets(tenant_id);
";

/// `tenant_id` is empty for a person without a tenant. `expires_at` is set for
/// a key that an admin added for somebody, and only then; such a key goes
/// without the idle limit that `last_seen_at` is held against.
const V4: &str = "
CREATE TABLE IF NOT EXISTS cp_ssh_keys (
    fingerprint TEXT PRIMARY KEY,
    public_key TEXT NOT NULL,
    key_type TEXT NOT NULL,
    name TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    tenant_id TEXT,
    role TEXT NOT NULL,
    created_at REAL NOT NULL,
    created_by TEXT NOT NULL,
    last_seen_at REAL NOT NULL,
    last_used_at REAL,
    expires_at REAL
);

CREATE INDEX IF NOT EXISTS ix_cp_ssh_keys_subject
    ON cp_ssh_keys(tenant_id, subject_id);
";

/// Who a resume token was given to. Those given out before do not say, and are
/// good for minutes only: they go.
const V5: &str = "
DROP TABLE IF EXISTS cp_resume_tokens;

CREATE TABLE cp_resume_tokens (
    token_value TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    role TEXT NOT NULL,
    created_at REAL NOT NULL,
    expires_at REAL NOT NULL,
    was_hijack_owner INTEGER NOT NULL DEFAULT 0,
    revoked_at REAL,
    holder TEXT
);
";

/// The migrations, in order.
pub(super) const MIGRATIONS: [(i64, &str); 5] = [(1, V1), (2, V2), (3, V3), (4, V4), (5, V5)];
/// The newest schema this build understands.
pub(super) const LATEST_VERSION: i64 = 5;
