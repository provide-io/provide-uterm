#
# SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
# SPDX-License-Identifier: AGPL-3.0-or-later
#
"""Schema v0005: who a resume token was given to.

Those given out before do not say, and are good for minutes only: they go.
"""

from __future__ import annotations

SQL = """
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
"""
