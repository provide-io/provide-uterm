//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the manager knows about one agent, and what a worker may say about itself.
 *
 * Port of `provide.uterm.manager.models` and of the payload models of its
 * routes. A game adds fields of its own to an agent; they are kept, and given
 * back with the others.
 */

import { type Coerced, coerceFloat, coerceInt, MESSAGES } from "../serverconfig/schema.ts";

/** One agent. The names are those on the wire. */
export interface AgentStatus {
  agent_id: string;
  session_id: string | null;
  /** `queued`, `running`, `recovering`, `blocked`, `disconnected`, `completed`, `error`, `stopped` or `unknown`. */
  state: string;
  /** Zero while it is queued. A worker may report another: it is shown, and never signalled. */
  pid: number | null;
  /** The configuration it was started from. */
  config: string | null;
  started_at: number | null;
  stopped_at: number | null;
  completed_at: number | null;
  /** When something was last heard of it. */
  last_update_time: number;
  error_message: string | null;
  error_type: string | null;
  error_timestamp: number | null;
  exit_reason: string | null;
  last_action: string | null;
  last_action_time: number | null;
  /** When the worker made the last report that counted, by its own clock. */
  status_reported_at: number | null;
  recent_actions: Record<string, unknown>[];
  is_hijacked: boolean;
  hijacked_by: string | null;
  hijacked_at: number | null;
  paused: boolean;
  respawned_from: string | null;
  /** The command that waits for the worker. Zero for none. */
  pending_command_seq: number;
  pending_command_type: string | null;
  pending_command_payload: Record<string, unknown>;
  manager_command_history: Record<string, unknown>[];
  /** What a game adds. */
  [extra: string]: unknown;
}

/** It has finished, and can be forgotten. */
export const TERMINAL_STATES: ReadonlySet<string> = new Set(["stopped", "error", "completed"]);

/** It is at work, and has to say so now and then. */
export const RUNNING_STATES: ReadonlySet<string> = new Set(["running", "recovering", "blocked"]);

/** It counts for the size the fleet is to have. */
export const ACTIVE_STATES: ReadonlySet<string> = new Set([...RUNNING_STATES, "queued"]);

/** An agent of which no more is known than `fields`. */
export function newAgent(agentId: string, fields: Partial<AgentStatus> = {}): AgentStatus {
  return {
    agent_id: agentId,
    session_id: null,
    state: "unknown",
    pid: null,
    config: null,
    started_at: null,
    stopped_at: null,
    completed_at: null,
    last_update_time: 0,
    error_message: null,
    error_type: null,
    error_timestamp: null,
    exit_reason: null,
    last_action: null,
    last_action_time: null,
    status_reported_at: null,
    recent_actions: [],
    is_hijacked: false,
    hijacked_by: null,
    hijacked_at: null,
    paused: false,
    respawned_from: null,
    pending_command_seq: 0,
    pending_command_type: null,
    pending_command_payload: {},
    manager_command_history: [],
    ...fields,
  };
}

type Kind = "str" | "int" | "float" | "bool" | "dict" | "rows";

/** The types of fields by name. One that ends in `?` may be null. */
type Fields = Readonly<Record<string, Kind | `${Kind}?`>>;

/** What a worker may say of itself when it registers. */
export const REGISTER_FIELDS: Fields = {
  session_id: "str?",
  state: "str",
  pid: "int?",
  started_at: "float?",
  stopped_at: "float?",
  completed_at: "float?",
  error_message: "str?",
  error_type: "str?",
  error_timestamp: "float?",
  exit_reason: "str?",
  last_action: "str?",
  last_action_time: "float?",
  status_reported_at: "float?",
  recent_actions: "rows",
  respawned_from: "str?",
};

/**
 * What only an operator or the manager decides, and no worker about itself.
 *
 * Who may set the command that waits for an agent commands it, and who sets
 * its `config` decides what a restart runs.
 */
export const OPERATOR_FIELDS: Fields = {
  config: "str?",
  hijacked_at: "float?",
  hijacked_by: "str?",
  is_hijacked: "bool",
  manager_command_history: "rows",
  paused: "bool",
  pending_command_payload: "dict",
  pending_command_seq: "int",
  pending_command_type: "str?",
};

/** What a state file may hold of an agent. */
export const SAVED_FIELDS: Fields = { ...REGISTER_FIELDS, ...OPERATOR_FIELDS, last_update_time: "float" };

/** What a report of a worker's status may hold. */
export const REPORT_FIELDS: Fields = {
  reported_at: "float?",
  last_manager_command_seq: "int?",
  pid: "int?",
  state: "str?",
  started_at: "float?",
  stopped_at: "float?",
  last_action: "str?",
  last_action_time: "float?",
  error_message: "str?",
  error_type: "str?",
  error_timestamp: "float?",
  exit_reason: "str?",
  recent_actions: "rows?",
};

/** One thing that is wrong with what was sent, as the reference's framework puts it. */
export interface Problem {
  type: string;
  loc: (string | number)[];
  msg: string;
}

/** Whether `value` is an object, and no list. */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function read(kind: Kind, value: unknown): Coerced {
  switch (kind) {
    case "int":
      return coerceInt(value);
    case "float":
      return coerceFloat(value);
    case "bool":
      return typeof value === "boolean" ? { value } : { error: "bool_type" };
    case "str":
      return typeof value === "string" ? { value } : { error: "string_type" };
    case "dict":
      return isRecord(value) ? { value } : { error: "dict_type" };
    case "rows":
      return Array.isArray(value) ? { value } : { error: "list_type" };
  }
}

function problem(type: string, ...loc: (string | number)[]): Problem {
  return { type, loc, msg: MESSAGES[type] as string };
}

/**
 * `data` with each of `fields` it holds as what it is to be, and the rest as it was.
 *
 * Text that spells a number is one, as it is for the reference's models.
 *
 * @returns Or what is wrong with it. That names fields, and quotes nothing that was sent.
 */
export function readFields(
  data: Readonly<Record<string, unknown>>,
  fields: Fields,
): { data: Record<string, unknown> } | { problems: Problem[] } {
  const taken: Record<string, unknown> = { ...data };
  const problems: Problem[] = [];
  for (const [name, type] of Object.entries(fields)) {
    if (!Object.hasOwn(data, name) || (data[name] === null && type.endsWith("?"))) {
      continue;
    }
    const kind = type.replace("?", "") as Kind;
    const found = read(kind, data[name]);
    if ("error" in found) {
      problems.push(problem(found.error, name));
    } else if (kind === "rows") {
      const rows = found.value as unknown[];
      problems.push(...rows.flatMap((row, index) => (isRecord(row) ? [] : [problem("dict_type", name, index)])));
    } else {
      taken[name] = found.value;
    }
  }
  return problems.length > 0 ? { problems } : { data: taken };
}
