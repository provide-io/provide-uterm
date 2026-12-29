//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The frames in a WebSocket message, and what of each one is kept.
 *
 * Port of `parse_stream` from `provide.uterm.cloudflare.contracts`.
 *
 * What a socket sends reaches every browser of the session, so a frame is
 * rebuilt from the fields its type has rather than passed on as it came. The
 * exceptions are the frames one side sends for the other to read, which are
 * passed on whole.
 */

import { ControlFrameDecoder, type ControlFrameProtocolError } from "../control-channel/index.ts";
import { PyFloat, PyInt, pyFloat, pyInt, pyStr } from "../pycompat/index.ts";

/** A frame as the runtime handles it. */
export type SessionFrame = Record<string, unknown> & { type: string };

/** How much one message, and one input, may hold. */
export interface MessageLimits {
  max_ws_message_bytes: number;
  max_input_chars: number;
}

/** A message that is not a stream of frames. Its text is sent back. */
export class FrameProtocolError extends Error {}

/** The types that carry nothing but their time. */
const BARE_TYPES: ReadonlySet<string> = new Set([
  "snapshot_req",
  "analyze_req",
  "error",
  "worker_connected",
  "worker_disconnected",
  "heartbeat",
  "ping",
  "hijack_request",
  "hijack_release",
  "hijack_step",
  "hello",
]);

/** The types passed on whole, for the other side to read. */
const RELAYED_TYPES: ReadonlySet<string> = new Set([
  "presence_update",
  "presence_sync",
  "presence_leave",
  "queued_input",
  "control_request",
  "http_action",
  "http_intercept_toggle",
  "http_inspect_toggle",
]);

/** The bounds of a protocol range. */
const RANGE_BOUNDS = ["min", "max", "preferred"] as const;

/** `float(value)`, if that is a number which JSON can say again. */
function finite(value: unknown): number | undefined {
  const plain = value instanceof PyFloat ? value.value : value instanceof PyInt ? Number(value.text) : value;
  const number = typeof plain === "string" ? pyFloat(plain) : typeof plain === "boolean" ? Number(plain) : plain;
  return Number.isFinite(number) ? (number as number) : undefined;
}

/** `str(value.get(name, ""))`. */
function text(value: Record<string, unknown>, name: string): string {
  return name in value ? pyStr(value[name]) : "";
}

/** The same, where a null stays one. */
function optionalText(value: Record<string, unknown>, name: string): string | null {
  return value[name] === null || value[name] === undefined ? null : pyStr(value[name]);
}

/** Whether a value is a JSON object. A number that JSON writes otherwise than this engine is one of a class. */
const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && Object.getPrototypeOf(value) === Object.prototype;

/** Whether a value is a number of rows or columns. */
const isSize = (value: unknown): boolean => Number.isInteger(value) && (value as number) > 0;

/** The numbers of a protocol range that can be read as one. */
function protocolRange(block: object): Record<string, number> {
  const range: Record<string, number> = {};
  for (const bound of RANGE_BOUNDS) {
    const version = pyInt((block as Record<string, unknown>)[bound]);
    if (version !== undefined) {
      range[bound] = version;
    }
  }
  return range;
}

/** What a snapshot says besides the text: the cursor, the size, the prompt and its question, as far as they are given. */
function aboutTheScreen(value: Record<string, unknown>): Record<string, unknown> {
  const isGiven: Readonly<Record<string, (said: unknown) => boolean>> = {
    cursor: isObject,
    cols: isSize,
    rows: isSize,
    prompt_detected: isObject,
    req_id: (said) => typeof said === "string",
  };
  return Object.fromEntries(
    Object.entries(isGiven)
      .filter(([name, fits]) => fits(value[name]))
      .map(([name]) => [name, value[name]]),
  );
}

/** What a worker says it is, as far as it can be read. */
function helloFields(value: Record<string, unknown>): Record<string, unknown> {
  const kept: Record<string, unknown> = {};
  if (value.input_mode === "hijack" || value.input_mode === "open") {
    kept.mode = value.input_mode;
  }
  const block = value.protocol;
  if (typeof block === "object" && block !== null && !Array.isArray(block)) {
    const range = protocolRange(block);
    if (Object.keys(range).length > 0) {
      kept.protocol = range;
    }
  }
  const version = pyInt(value.protocol_version);
  if (version !== undefined) {
    kept.protocol_version = version;
  }
  return kept;
}

/** The fields a type has, read off what was sent. */
function fieldsOf(type: string, value: Record<string, unknown>, limits: MessageLimits): Record<string, unknown> {
  switch (type) {
    case "input": {
      const data = text(value, "data");
      // Characters, not UTF-16 units.
      if ([...data].length > limits.max_input_chars) {
        throw new FrameProtocolError("input too large");
      }
      return { data };
    }
    case "snapshot":
      return { screen: text(value, "screen"), ...aboutTheScreen(value) };
    case "term":
      return { data: text(value, "data") };
    case "control":
      return { action: text(value, "action"), owner: optionalText(value, "owner") };
    case "analysis":
      return { formatted: text(value, "formatted") };
    case "hijack_state":
      return {
        hijacked: Boolean(value.hijacked),
        owner: optionalText(value, "owner"),
        lease_expires_at: finite(value.lease_expires_at) ?? null,
      };
    case "worker_hello":
      return helloFields(value);
    case "resume":
      return { token: text(value, "token") };
    case "ack":
      return { bytes: Number.isInteger(value.bytes) ? value.bytes : 0 };
  }
  if (BARE_TYPES.has(type)) {
    return {};
  }
  if (RELAYED_TYPES.has(type)) {
    const { type: _type, ts: _ts, ...rest } = value;
    return rest;
  }
  throw new FrameProtocolError(`unsupported frame type: ${type}`);
}

/** One frame, rebuilt from the fields its type has. */
function normalizeFrame(value: Record<string, unknown>, limits: MessageLimits, now: number): SessionFrame {
  const type = value.type;
  if (typeof type !== "string") {
    throw new FrameProtocolError("missing frame type");
  }
  return { ...fieldsOf(type, value, limits), type, ts: finite(value.ts) ?? now };
}

/**
 * Read a message as the frames it holds.
 *
 * All of them or none: a message with one frame that cannot be read is
 * refused before any of it is acted on.
 *
 * @param dataType What text outside a frame is: output from a worker, input
 *   from a browser.
 * @param now What a frame without a time is stamped with, in seconds.
 * @throws {FrameProtocolError} Saying what was wrong with it.
 */
export function parseStream(
  raw: string,
  dataType: "input" | "term",
  limits: MessageLimits,
  now: number,
): SessionFrame[] {
  if (Buffer.byteLength(raw, "utf-8") > limits.max_ws_message_bytes) {
    throw new FrameProtocolError("message too large");
  }
  const decoder = new ControlFrameDecoder({ maxControlPayloadBytes: limits.max_ws_message_bytes });
  let chunks: ReturnType<ControlFrameDecoder["feed"]>;
  try {
    chunks = [...decoder.feed(raw), ...decoder.finish()];
  } catch (error) {
    throw new FrameProtocolError((error as ControlFrameProtocolError).message);
  }
  if (chunks.length === 0) {
    throw new FrameProtocolError("empty frame");
  }
  return chunks.map((chunk) =>
    normalizeFrame(
      chunk.kind === "control" ? chunk.control : { type: dataType, data: chunk.data, ts: now },
      limits,
      now,
    ),
  );
}
