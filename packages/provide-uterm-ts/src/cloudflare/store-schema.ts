//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The tables in a session's Durable Object, as the Python Worker makes them:
 * a deployment can go from one Worker to the other with what is in them.
 */

/** The tables a session needs. */
export const SCHEMA: readonly string[] = [
  `CREATE TABLE IF NOT EXISTS session_state (
                worker_id TEXT PRIMARY KEY, hijack_id TEXT, owner TEXT,
                lease_expires_at REAL, last_snapshot_json TEXT, deleted_at REAL,
                event_seq INTEGER NOT NULL DEFAULT 0, updated_at REAL NOT NULL,
                acquired_by TEXT, worker_generation TEXT)`,
  `CREATE TABLE IF NOT EXISTS session_events (
                worker_id TEXT NOT NULL, seq INTEGER NOT NULL, ts REAL NOT NULL,
                event_type TEXT NOT NULL, payload_json TEXT NOT NULL,
                PRIMARY KEY (worker_id, seq))`,
  `CREATE TABLE IF NOT EXISTS runtime_activations (
                worker_id TEXT PRIMARY KEY, incarnation TEXT NOT NULL,
                activation_seq INTEGER NOT NULL, activated_at REAL NOT NULL)`,
  `CREATE TABLE IF NOT EXISTS resume_tokens (
                token TEXT PRIMARY KEY, worker_id TEXT NOT NULL,
                role TEXT NOT NULL DEFAULT 'viewer', was_hijack_owner INTEGER NOT NULL DEFAULT 0,
                created_at REAL NOT NULL, expires_at REAL NOT NULL)`,
  `CREATE TABLE IF NOT EXISTS webhooks (
                webhook_id TEXT PRIMARY KEY, session_id TEXT NOT NULL, url TEXT NOT NULL,
                event_types_json TEXT, pattern TEXT, secret TEXT)`,
  `CREATE TABLE IF NOT EXISTS session_meta (
                worker_id TEXT PRIMARY KEY, display_name TEXT NOT NULL DEFAULT '',
                connector_type TEXT NOT NULL DEFAULT 'unknown', created_at REAL NOT NULL DEFAULT 0,
                tags_json TEXT NOT NULL DEFAULT '[]', visibility TEXT NOT NULL DEFAULT 'public',
                owner TEXT, tenant_id TEXT)`,
  `CREATE TABLE IF NOT EXISTS tunnel_invite_state (
                worker_id TEXT PRIMARY KEY, entry_json TEXT NOT NULL, updated_at REAL NOT NULL)`,
];

/**
 * Columns added after the first schema shipped.
 *
 * Applied inside a suppressed failure, because every start after the first
 * finds them already there — and a store that refused to open would lose the
 * session rather than the column.
 */
export const LATER_COLUMNS: readonly string[] = [
  "ALTER TABLE session_state ADD COLUMN input_mode TEXT NOT NULL DEFAULT 'hijack'",
  "ALTER TABLE session_state ADD COLUMN deleted_at REAL",
  "ALTER TABLE session_state ADD COLUMN acquired_by TEXT",
  "ALTER TABLE session_state ADD COLUMN worker_generation TEXT",
  "ALTER TABLE session_meta ADD COLUMN tenant_id TEXT",
];
