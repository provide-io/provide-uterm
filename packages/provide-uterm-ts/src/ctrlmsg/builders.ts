//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Typed builder functions for control-channel protocol messages.
 *
 * Each builder returns a fresh object ready to pass to
 * `encodeControlFrame`. Required fields are validated; optional fields are
 * omitted when not supplied so the serialised JSON stays lean.
 *
 * Port of the Python module `provide.uterm.control_channel_builders`.
 */

/**
 * Build a `session_token` control message.
 *
 * @throws {Error} If `token` is empty.
 */
export function makeSessionToken(token: string, playerId?: number): Record<string, unknown> {
  if (token === "") {
    throw new Error("make_session_token: 'token' must be a non-empty string");
  }
  const message: Record<string, unknown> = { type: "session_token", token };
  if (playerId !== undefined) {
    message.player_id = playerId;
  }
  return message;
}

/**
 * Build a `resume` control message.
 *
 * @throws {Error} If `token` is empty.
 */
export function makeResume(token: string, playerId?: number): Record<string, unknown> {
  if (token === "") {
    throw new Error("make_resume: 'token' must be a non-empty string");
  }
  const message: Record<string, unknown> = { type: "resume", token };
  if (playerId !== undefined) {
    message.player_id = playerId;
  }
  return message;
}

/** Build a `resume_ok` control message. */
export function makeResumeOk(): Record<string, unknown> {
  return { type: "resume_ok" };
}

/** Build a `resume_failed` control message. */
export function makeResumeFailed(reason?: string): Record<string, unknown> {
  const message: Record<string, unknown> = { type: "resume_failed" };
  if (reason !== undefined) {
    message.reason = reason;
  }
  return message;
}

/** Build a `presence_update` control message with arbitrary extra fields. */
export function makePresenceUpdate(userId: string, fields: Record<string, unknown> = {}): Record<string, unknown> {
  return { type: "presence_update", user_id: userId, ...fields };
}

/** Fields `LinkPatternEntry` models, with the types the reference accepts. */
const LINK_PATTERN_FIELDS: Readonly<Record<string, (value: unknown) => boolean>> = {
  pattern: (value) => typeof value === "string",
  action: (value) => value === "cmd" || value === "url" || value === "key" || value === "focus",
  id: (value) => typeof value === "string",
  flags: (value) => typeof value === "string",
  // Modelled as `int | str | None`, so a string group is valid as written.
  group: (value) => typeof value === "number" || typeof value === "string",
  // Modelled as `Any`, so any JSON value survives.
  payload: () => true,
  hover: (value) => typeof value === "string",
  line_contains: (value) => typeof value === "string",
  class: (value) => typeof value === "string",
};

/** Fields that must be present on every entry. */
const LINK_PATTERN_REQUIRED = ["pattern", "action"] as const;

/**
 * Validate one link-pattern entry against the modelled field set.
 *
 * The reference model is `extra="forbid"`, so an unmodelled field is an error
 * rather than being silently dropped on the wire.
 */
function validateLinkPatternEntry(entry: Record<string, unknown>): string | undefined {
  for (const required of LINK_PATTERN_REQUIRED) {
    if (!(required in entry)) {
      return `${required} is required`;
    }
  }
  for (const [key, value] of Object.entries(entry)) {
    const check = LINK_PATTERN_FIELDS[key];
    if (check === undefined) {
      return `${key} is not a modelled field`;
    }
    if (value !== null && !check(value)) {
      return `${key} has the wrong type`;
    }
  }
  return undefined;
}

/**
 * Build a `link_patterns` control message.
 *
 * Each entry is validated against the modelled field set: `pattern` and
 * `action` are required, and an unmodelled field is refused rather than
 * dropped.
 *
 * @throws {Error} If any entry is malformed, naming the offending index.
 */
export function makeLinkPatterns(patterns: ReadonlyArray<Record<string, unknown>>): Record<string, unknown> {
  const entries: Array<Record<string, unknown>> = [];
  for (const [index, entry] of patterns.entries()) {
    const problem = validateLinkPatternEntry(entry);
    if (problem !== undefined) {
      throw new Error(`make_link_patterns: entry[${index}] is invalid: ${problem}`);
    }
    // Null-valued optional fields are dropped, matching exclude_none.
    const cleaned: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(entry)) {
      if (value !== null) {
        cleaned[key] = value;
      }
    }
    entries.push(cleaned);
  }
  return { type: "link_patterns", patterns: entries };
}
