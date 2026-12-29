#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Schema v0004: the SSH keys that people log in with through a gateway.

``tenant_id`` is empty for a person without a tenant. ``expires_at`` is set for
a key that an admin added for somebody, and only then; such a key goes without
the idle limit that ``last_seen_at`` is held against.
"""

from __future__ import annotations

SQL = """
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
"""
