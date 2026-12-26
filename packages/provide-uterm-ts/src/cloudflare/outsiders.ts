//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a session for everybody shows to those who are not of its tenant.
 *
 * They watch the terminal. Who else is there, who has the keyboard and what
 * they are about to do is for the people of the session.
 */

/** The frames and events that are about people, or that wait for somebody's decision. */
const OF_THE_PEOPLE: ReadonlySet<string> = new Set([
  "presence_sync",
  "presence_update",
  "presence_leave",
  "queued_input",
  "control_request",
  "control_transfer",
  "fanout_input",
  "terminal.fanout.hold",
  "approval_resolved",
]);

/** Where a frame or an event says who did it, or whose session it is. */
const WHO: ReadonlySet<string> = new Set(["owner", "principal", "tenant_id"]);

/** What an outsider learns of a session's record. Neither whose it is nor what it connects to. */
const RECORD_FIELDS: ReadonlySet<string> = new Set([
  "session_id",
  "display_name",
  "created_at",
  "connector_type",
  "lifecycle_state",
  "input_mode",
  "connected",
  "auto_start",
  "tags",
  "recording_enabled",
  "recording_available",
  "visibility",
  "last_error",
  "hijacked",
]);

/** A frame or an event as an outsider sees it, or nothing if it is not for them. */
export const seenFromOutside = (type: string, fields: object): Record<string, unknown> | undefined =>
  OF_THE_PEOPLE.has(type) ? undefined : Object.fromEntries(Object.entries(fields).filter(([name]) => !WHO.has(name)));

/** A session's record as an outsider sees it. */
export const recordFromOutside = (record: Record<string, unknown>): Record<string, unknown> => ({
  ...Object.fromEntries(Object.entries(record).filter(([name]) => RECORD_FIELDS.has(name))),
  owner: null,
  tenant_id: null,
});
