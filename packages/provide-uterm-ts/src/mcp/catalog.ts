//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import type { Tool } from "@modelcontextprotocol/sdk/types.js";

type Kind = "string" | "integer" | "number" | "array";
export type Field = readonly [kind: Kind, fallback?: string | number | null];
export interface Definition {
  name: string;
  description: string;
  fields: Record<string, Field>;
}

// Public signatures and docstrings from the Python MCP app's list_tools.
// Keep insertion order for both tools/list and argument diagnostics.
export const catalog: Definition[] = [
  {
    name: "hijack_begin",
    description: "Acquire a lease-based hijack session for a running worker.",
    fields: { worker_id: ["string"], lease_s: ["integer", 90], owner: ["string", "operator"] },
  },
  {
    name: "hijack_heartbeat",
    description: "Extend a hijack lease.",
    fields: { worker_id: ["string"], hijack_id: ["string"], lease_s: ["integer", 90] },
  },
  {
    name: "hijack_read",
    description:
      'Read snapshot or events from an active hijack session.\n\nParameters\n----------\nmode:\n    ``"snapshot"`` for current terminal state,\n    ``"events"`` for event log.\noutput:\n    ``"text"`` — plain text, ANSI stripped (default).\n    ``"rendered"`` — visual grid with layout metadata.\n    ``"raw"`` — full fidelity, ANSI intact.\nwait_ms:\n    Snapshot polling timeout (snapshot mode only).\nafter_seq:\n    Return events after this sequence number (events mode only).\nlimit:\n    Max events to return (events mode only).\ntail_lines:\n    When set, trim the screen text to the last N lines.\n    Useful for reducing context when only recent output matters.\n',
    fields: {
      worker_id: ["string"],
      hijack_id: ["string"],
      mode: ["string", "snapshot"],
      output: ["string", "text"],
      wait_ms: ["integer", 1500],
      after_seq: ["integer", 0],
      limit: ["integer", 200],
      tail_lines: ["integer", null],
    },
  },
  {
    name: "hijack_send",
    description:
      "Send input to a hijacked worker, optionally guarded by prompt/regex.\n\n``success`` means the keys were typed. Keys that are held for approval or\nkept until the line is complete are not, and ``status`` and ``message``\nsay so.\n",
    fields: {
      worker_id: ["string"],
      hijack_id: ["string"],
      keys: ["string"],
      expect_prompt_id: ["string", null],
      expect_regex: ["string", null],
      timeout_ms: ["integer", 2000],
      poll_interval_ms: ["integer", 120],
    },
  },
  {
    name: "hijack_step",
    description: "Single-step a hijacked worker loop.",
    fields: { worker_id: ["string"], hijack_id: ["string"] },
  },
  {
    name: "hijack_release",
    description: "Release hijack session and resume worker automation.",
    fields: { worker_id: ["string"], hijack_id: ["string"] },
  },
  { name: "server_health", description: "Health check the provide-uterm server.", fields: {} },
  {
    name: "session_set_mode",
    description: "Set session input mode (hijack/open).",
    fields: { session_id: ["string"], mode: ["string"] },
  },
  {
    name: "worker_input_mode",
    description: "Set worker input mode directly (hijack/open).",
    fields: { worker_id: ["string"], mode: ["string"] },
  },
  { name: "worker_disconnect", description: "Disconnect a worker WebSocket.", fields: { worker_id: ["string"] } },
  { name: "session_list", description: "List all sessions with status.", fields: {} },
  { name: "session_status", description: "Get a single session's details.", fields: { session_id: ["string"] } },
  {
    name: "session_read",
    description:
      'Get terminal snapshot for a session.\n\nThe snapshot\'s fields are the result\'s own, beside ``success``. A\nsession that has shown nothing yet has ``data`` null instead.\n\nParameters\n----------\noutput:\n    ``"text"`` — plain text, ANSI stripped (default).\n    ``"rendered"`` — visual grid with layout metadata.\n    ``"raw"`` — full fidelity, ANSI intact.\ntail_lines:\n    When set, trim the screen text to the last N lines.\n',
    fields: { session_id: ["string"], output: ["string", "text"], tail_lines: ["integer", null] },
  },
  { name: "session_connect", description: "Start/connect a session.", fields: { session_id: ["string"] } },
  { name: "session_disconnect", description: "Stop/disconnect a session.", fields: { session_id: ["string"] } },
  {
    name: "session_create",
    description: "Create an ephemeral session via quick-connect.",
    fields: {
      connector_type: ["string"],
      display_name: ["string", null],
      host: ["string", null],
      port: ["integer", null],
      url: ["string", null],
      username: ["string", null],
      password: ["string", null],
      input_mode: ["string", null],
    },
  },
  {
    name: "session_watch",
    description:
      'Watch a session for events in real time.\n\nSubscribes to the session event stream and returns events as they arrive.\nWhen the server\'s EventBus is not configured, returns recent events from\nthe ring buffer instead (graceful fallback).\n\nParameters\n----------\nevent_types:\n    Comma-separated list of event types to filter on\n    (e.g. ``"snapshot,input_send"``).  Omit to receive all types.\npattern:\n    Regex applied to ``snapshot`` event ``data.screen`` text.\n    Only matching snapshots are returned.\ntimeout_s:\n    How long to wait for events before returning (clamped to 30 s).\nmax_events:\n    Maximum events to collect before returning early (clamped to\n    1-50).\n',
    fields: {
      session_id: ["string"],
      event_types: ["string", null],
      pattern: ["string", null],
      timeout_s: ["number", 10.0],
      max_events: ["integer", 50],
    },
  },
  {
    name: "session_subscribe",
    description:
      'Session subscription for agent loops.\n\nLike ``session_watch``, but it waits as long and collects as much as\nthe server allows by default, and says whether *pattern* fired — for\nexample, to wait for a shell prompt before sending the next command.\nCall it again to keep waiting.\n\nReturns when *max_events* events have been collected, the *pattern*\nfires at least once, or *duration_s* elapses — whichever comes first.\n\nParameters\n----------\nevent_types:\n    Comma-separated list of event types to filter on\n    (e.g. ``"snapshot"``).  Omit to receive all types.\npattern:\n    Regex applied to ``snapshot`` event ``data.screen`` text.\n    Only matching snapshots are returned.  When this fires,\n    ``matched_pattern`` will be ``True`` in the response.\nduration_s:\n    How long to subscribe before returning (clamped to 1-30 s).\nmax_events:\n    Maximum events to collect before returning early (clamped to\n    1-200).\n',
    fields: {
      session_id: ["string"],
      event_types: ["string", null],
      pattern: ["string", null],
      duration_s: ["number", 30.0],
      max_events: ["integer", 200],
    },
  },
  {
    name: "fanout_group_create",
    description: "Create a fan-out group to broadcast input to multiple sessions simultaneously.",
    fields: { session_ids: ["array"], name: ["string", "fleet"], mode: ["string", "parallel"] },
  },
  {
    name: "fanout_send",
    description:
      "Broadcast input to all sessions in a fan-out group and return per-session results with divergence detection.",
    fields: {
      group_id: ["string"],
      data: ["string"],
      quiesce_ms: ["integer", 500],
      max_response_ms: ["integer", 10000],
    },
  },
  {
    name: "session_annotate",
    description: "Add an annotation to a session's recording timeline. Use this to mark important moments.",
    fields: { session_id: ["string"], label: ["string"], description: ["string", ""], severity: ["string", "info"] },
  },
  {
    name: "gui_hijack_begin",
    description: "Acquire a lease-based hijack session for GUI interactions.",
    fields: { worker_id: ["string"], lease_s: ["integer", 90], owner: ["string", "operator"] },
  },
  {
    name: "gui_hijack_release",
    description: "Release GUI hijack session.",
    fields: { worker_id: ["string"], hijack_id: ["string"] },
  },
  {
    name: "gui_screenshot",
    description: "Take a screenshot of the GUI.",
    fields: { worker_id: ["string"], hijack_id: ["string"] },
  },
  {
    name: "gui_click",
    description: "Click on the GUI.",
    fields: {
      worker_id: ["string"],
      hijack_id: ["string"],
      x: ["integer"],
      y: ["integer"],
      button: ["string", "left"],
    },
  },
  {
    name: "gui_type",
    description: "Type text on the GUI.",
    fields: { worker_id: ["string"], hijack_id: ["string"], text: ["string"] },
  },
  {
    name: "gui_key",
    description: "Send GUI key event.",
    fields: { worker_id: ["string"], hijack_id: ["string"], key_name: ["string"] },
  },
  {
    name: "gui_drag",
    description: "Send GUI drag event.",
    fields: {
      worker_id: ["string"],
      hijack_id: ["string"],
      start_x: ["integer"],
      start_y: ["integer"],
      end_x: ["integer"],
      end_y: ["integer"],
    },
  },
];

export function describeTool({ name, description, fields }: Definition): Tool {
  const required: string[] = [];
  const properties: Record<string, object> = {};
  for (const [key, [type, fallback]] of Object.entries(fields)) {
    const title = key
      .split("_")
      .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
      .join(" ");
    if (fallback === undefined) required.push(key);
    properties[key] =
      fallback === null
        ? { anyOf: [{ type }, { type: "null" }], default: null, title }
        : type === "array"
          ? { items: { type: "string" }, title, type }
          : { ...(fallback === undefined ? {} : { default: fallback }), title, type };
  }
  return {
    name,
    description,
    inputSchema: { properties, ...(required.length ? { required } : {}), title: `${name}Arguments`, type: "object" },
    outputSchema: { additionalProperties: true, title: `${name}DictOutput`, type: "object" },
  };
}
