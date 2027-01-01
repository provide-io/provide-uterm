//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a client asks a session to be, checked.
 *
 * Port of `SessionRegistry._validate_create_payload` and of the checks
 * `update_session` makes. The words are the reference's: clients show them.
 */

import { pyTruthy, registeredTypes } from "../connectors/index.ts";
import { pyRepr, pyStr } from "../pycompat/index.ts";
import { coerceSection, externalComplaint, sessionIdComplaint, validateSection } from "../serverconfig/index.ts";
import { type SessionDefinition, sessionDefinitionFrom } from "./session-status.ts";

/** What was asked for is no session. */
export class SessionValidationError extends Error {}

/** The fields that may change while a session lives. Its owner may too, if an admin says so. */
export const MUTABLE_FIELDS = [
  "display_name",
  "input_mode",
  "visibility",
  "auto_start",
  "tags",
  "recording_enabled",
  "connector_config",
] as const;

/** One field a client may change. */
type MutableField = (typeof MUTABLE_FIELDS)[number] | "owner";

/** What changes of a session. */
export type SessionChange = Partial<Pick<SessionDefinition, MutableField>>;

const INPUT_MODES = new Set(["open", "hijack"]);
const VISIBILITIES = new Set(["public", "operator", "private"]);
const INPUT_MODE_COMPLAINT = "input_mode must be 'open' or 'hijack'";
const VISIBILITY_COMPLAINT = "visibility must be 'public', 'operator', or 'private'";

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Which field has a type no session can hold, if one has. Port of `unusable_session_field`. */
function unusableField(payload: Readonly<Record<string, unknown>>): string | undefined {
  const { connector_config = {}, tags = [], input_mode = "", visibility = "" } = payload;
  if (!isObject(connector_config)) {
    return "connector_config must be an object";
  }
  if (!Array.isArray(tags) || !tags.every((tag) => typeof tag === "string")) {
    return "tags must be a list of strings";
  }
  for (const key of ["presence", "keystroke_replay_confirm"]) {
    if (key in payload && typeof payload[key] !== "boolean") return `${key} must be a boolean`;
  }
  const { auto_transfer_idle_s: idle = 30, keystroke_queue: queue = "display" } = payload;
  if (typeof idle !== "number" || !Number.isInteger(idle) || idle < 0)
    return "auto_transfer_idle_s must be a non-negative integer";
  if (queue !== "display" && queue !== "replay") return "keystroke_queue must be 'display' or 'replay'";
  if (typeof input_mode !== "string") {
    return INPUT_MODE_COMPLAINT;
  }
  return typeof visibility === "string" ? undefined : VISIBILITY_COMPLAINT;
}

function refuse(complaint: string | undefined): void {
  if (complaint !== undefined) {
    throw new SessionValidationError(complaint);
  }
}

/** The id a session is to have. */
function sessionIdFrom(value: unknown): string {
  if (value === undefined || value === null) {
    throw new SessionValidationError("session_id is required");
  }
  const sessionId = pyStr(value);
  refuse(sessionIdComplaint(sessionId));
  return sessionId;
}

/**
 * The session a client asks for.
 *
 * @throws {SessionValidationError} When it asks for something that is none.
 */
export function sessionFromBody(
  payload: Readonly<Record<string, unknown>>,
  defaultVisibility: string,
  createdAt: string,
): SessionDefinition {
  const sessionId = sessionIdFrom(payload.session_id);
  const { connector_type = "shell", display_name = sessionId, input_mode = "open" } = payload;
  const connectorType = pyStr(connector_type);
  const known = [...registeredTypes()].sort();
  if (connectorType !== "external" && !known.includes(connectorType)) {
    const listed = known.map(pyRepr).join(", ");
    throw new SessionValidationError(`connector_type must be one of [${listed}], got: ${pyRepr(connectorType)}`);
  }
  refuse(unusableField(payload));
  const external = connectorType === "external";
  if (external) refuse(externalComplaint(sessionId, (payload.connector_config ?? {}) as Record<string, unknown>));
  const inputMode = input_mode as string;
  if (!INPUT_MODES.has(inputMode)) {
    throw new SessionValidationError(`${INPUT_MODE_COMPLAINT}, got: ${pyRepr(inputMode)}`);
  }
  const visibility = (payload.visibility ?? defaultVisibility) as string;
  if (!VISIBILITIES.has(visibility)) {
    throw new SessionValidationError(`${VISIBILITY_COMPLAINT}, got: ${pyRepr(visibility)}`);
  }
  const { recording_enabled = null, owner = null, tenant_id = null } = payload;
  return sessionDefinitionFrom(
    {
      session_id: sessionId,
      display_name: pyStr(display_name),
      connector_type: connectorType,
      connector_config: { ...(payload.connector_config as Record<string, unknown> | undefined) },
      input_mode: external ? "hijack" : inputMode,
      auto_start: !external && pyTruthy(payload.auto_start ?? null),
      tags: [...((payload.tags as string[] | undefined) ?? [])],
      recording_enabled: recording_enabled === null ? null : pyTruthy(recording_enabled),
      owner: owner === null ? null : pyStr(owner),
      // The server's own word: a client that names one is refused before this.
      tenant_id,
      visibility,
      ephemeral: pyTruthy(payload.ephemeral ?? null),
      presence: payload.presence,
      auto_transfer_idle_s: payload.auto_transfer_idle_s,
      keystroke_queue: payload.keystroke_queue,
      keystroke_replay_confirm: payload.keystroke_replay_confirm,
    },
    createdAt,
  );
}

/**
 * What a client asks to change of `session`, as the session would hold it.
 *
 * Empty when it names nothing that may change: what may not is passed over,
 * as in the reference.
 *
 * @throws {SessionValidationError} When the session could not be that.
 */
export function changeFromBody(
  payload: Readonly<Record<string, unknown>>,
  session: SessionDefinition,
  allowOwnerChange: boolean,
): SessionChange {
  const fields: readonly MutableField[] = allowOwnerChange ? [...MUTABLE_FIELDS, "owner"] : MUTABLE_FIELDS;
  const given = fields.filter((field) => field in payload);
  const updates = Object.fromEntries(given.map((field) => [field, payload[field]]));
  refuse(unusableField(updates));
  // When it was made is the server's to know, and no field of a definition.
  const { created_at: _createdAt, ...held } = session;
  const merged = { ...held, ...updates };
  refuse(validateSection("SessionDefinition", merged)[0]?.msg);
  const accepted = coerceSection("SessionDefinition", merged);
  return Object.fromEntries(given.map((field) => [field, accepted[field]]));
}
