//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a session's Durable Object keeps, as the store hands it out. */

/** Who holds the right to type, and until when. */
export interface LeaseRecord {
  workerId: string;
  hijackId: string;
  owner: string;
  leaseExpiresAt: number;
  /** The connection that acquired the lease, when the caller says. */
  acquiredBy?: string | null;
}

/** What a session says about itself. */
export interface SessionMetaRecord {
  display_name: string;
  connector_type: string;
  created_at: number;
  tags: unknown[];
  visibility: string;
  owner: unknown;
  tenant_id: unknown;
}

/** A session's persisted state. */
export interface SessionStateRecord {
  worker_id: unknown;
  hijack_id: unknown;
  owner: unknown;
  lease_expires_at: unknown;
  last_snapshot: unknown;
  event_seq: number;
  input_mode: string;
  deleted_at: unknown;
  acquired_by: unknown;
  worker_generation: unknown;
}

/** The witness one cold runtime leaves behind when it starts. */
export interface RuntimeActivationRecord {
  /** The runtime's own identifier for this incarnation. */
  incarnation: string;
  /** How many times a runtime has activated for this session, from one. */
  activation_seq: number;
}

/** One thing that happened to a session. */
export interface SessionEvent {
  seq: number;
  ts: number;
  type: string;
  data: unknown;
}

/** A registered webhook. */
export interface WebhookRecord {
  webhook_id: string;
  session_id: string;
  url: string;
  event_types: unknown;
  pattern: unknown;
  secret: unknown;
}

/** A token that lets a browser pick a session back up. */
export interface ResumeTokenRecord {
  token: unknown;
  worker_id: unknown;
  role: string;
  was_hijack_owner: boolean;
  created_at: number;
  expires_at: number;
}

/** One entry in the recording view of the log. */
export interface RecordingEntry {
  ts: number;
  event: string;
  data: unknown;
}

/** How a recording is queried. */
export interface RecordingQuery {
  limit?: number;
  /** Where to start. Absent means the tail. */
  offset?: number;
  /** Only entries of this type. */
  event?: string;
  /** How much is read at most, in characters. One entry is read however long. */
  maxChars?: number;
}
