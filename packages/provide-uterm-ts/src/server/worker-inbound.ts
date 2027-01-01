//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a hub does with what a worker sends it.
 *
 * Port of `provide.uterm.server.bridge.routes.websockets_worker` and of the
 * message half of `_ws_worker_term`. A connector this server runs itself and a
 * worker that connected over a socket come through here alike, as in the
 * reference, whose own connectors reach their hub over a socket too.
 */

import { MAX_PROTOCOL_VERSION, MIN_PROTOCOL_VERSION, negotiateProtocolVersion } from "../bridge/contracts.ts";
import { type ProtocolRange, readClientProtocolRange } from "../bridge/worker-hello.ts";
import {
  coerceWorkerStatusFrame,
  makeAnalysisFrame,
  makeSnapshotFrame,
  makeTermFrame,
  type SnapshotFrameArgs,
} from "../frames/index.ts";
import { isForThoseWhoWait, safeFloat, type WorkerSocket } from "../hub/index.ts";
import { pyStr, safeInt } from "../pycompat/index.ts";
import type { SessionHub } from "./session-hub.ts";

/** Screen a worker is taken to have when it does not say. */
const DEFAULT_COLS = 80;
const DEFAULT_ROWS = 25;

/** A frame that is not what its type says. */
export class InvalidWorkerFrameError extends Error {}

/** Why a worker cannot be talked to: the versions it speaks, none of which this hub does. */
export interface ProtocolMismatch extends Record<string, unknown> {
  type: "error";
  reason: "protocol_mismatch";
}

/** Which worker a frame came from, and when. */
export interface WorkerSource {
  hub: SessionHub;
  workerId: string;
  socket: WorkerSocket;
  /** Wall-clock seconds. */
  now: number;
}

/**
 * Coerce to an integer but preserve absence as `null`.
 *
 * Deliberately not `safeInt`, which substitutes a default: a worker predating
 * the ingest counters has to stay distinguishable from one reporting a genuine
 * zero, which is the ambiguity these counters exist to remove.
 */
function optionalInt(value: unknown): number | null {
  return typeof value === "number" && Number.isInteger(value) ? value : null;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The text of a field; an absent one is empty. */
function textOf(message: Record<string, unknown>, field: string): string {
  return message[field] === undefined ? "" : pyStr(message[field]);
}

/** Whether a field is set; an absent one is `absent`. */
function flagOf(message: Record<string, unknown>, field: string, absent: boolean): boolean {
  return message[field] === undefined ? absent : Boolean(message[field]);
}

/** Half a character: with the `u` flag a pair of them is one that is whole. */
const LONE_SURROGATE = /\p{Cs}/u;

/**
 * Refuse what no viewer can be sent, for one of them would be the first to
 * notice: a number that is none, and half a character, which JSON has an escape
 * for and UTF-8 nothing.
 */
export function sendable(frame: Record<string, unknown>): Record<string, unknown> {
  JSON.stringify(frame, (name, value: unknown) => {
    if (typeof value === "number" && !Number.isFinite(value)) {
      throw new InvalidWorkerFrameError("a number that is not finite");
    }
    if (LONE_SURROGATE.test(name) || (typeof value === "string" && LONE_SURROGATE.test(value))) {
      throw new InvalidWorkerFrameError("half a character");
    }
    return value;
  });
  return frame;
}

/** An integer as the reference's models read one: whole numbers, flags and digits. */
function wholeNumber(value: unknown): number | undefined {
  const read = typeof value === "string" && /^\s*[+-]?\d+\s*$/.test(value) ? Number(value) : value;
  const number = typeof read === "boolean" ? Number(read) : read;
  return Number.isInteger(number) ? (number as number) : undefined;
}

function cursorOf(message: Record<string, unknown>): Record<string, number> | null {
  const value = message.cursor;
  if (value === undefined) {
    return { x: 0, y: 0 };
  }
  if (value === null) {
    return null;
  }
  if (!isRecord(value)) {
    throw new InvalidWorkerFrameError("cursor: not an object");
  }
  return Object.fromEntries(
    Object.entries(value).map(([axis, position]) => {
      const read = wholeNumber(position);
      if (read === undefined) {
        throw new InvalidWorkerFrameError("cursor: not an integer");
      }
      return [axis, read];
    }),
  );
}

/**
 * The frame a worker's snapshot becomes, for whoever renders it.
 *
 * Rebuilt field by field, which is why a worker that sent nonsense for `cols`
 * gets a usable number rather than poisoning every client that draws the
 * screen, and why anything not named here goes no further.
 */
export function workerSnapshotFrame(
  message: Record<string, unknown>,
  now: number,
  includeRepaint = true,
): Record<string, unknown> {
  const { prompt_detected: prompt = null, raw_tail: rawTail = null } = message;
  if (prompt !== null && !isRecord(prompt)) {
    throw new InvalidWorkerFrameError("prompt_detected: not an object");
  }
  if (rawTail !== null && typeof rawTail !== "string") {
    throw new InvalidWorkerFrameError("raw_tail: not a text");
  }
  const frame = makeSnapshotFrame({
    screen: textOf(message, "screen"),
    cursor: cursorOf(message) as SnapshotFrameArgs["cursor"],
    cols: safeInt(message.cols, DEFAULT_COLS, { minVal: 1 }),
    rows: safeInt(message.rows, DEFAULT_ROWS, { minVal: 1 }),
    screenHash: textOf(message, "screen_hash"),
    cursorAtEnd: flagOf(message, "cursor_at_end", true),
    hasTrailingSpace: flagOf(message, "has_trailing_space", false),
    promptDetected: prompt,
    rawTail,
    // Forwarded and never made up: only the worker can count what its own
    // reader took in before any emulator work.
    chunksRead: optionalInt(message.chunks_read),
    bytesRead: optionalInt(message.bytes_read),
    ts: safeFloat(message.ts, now),
  });
  if (includeRepaint && typeof message.ansi_repaint === "string")
    Object.assign(frame, { ansi_repaint: message.ansi_repaint });
  return sendable(frame as unknown as Record<string, unknown>);
}

/** Output of the terminal: to every browser, and into the events. */
export async function acceptWorkerOutput({ hub, workerId, now, socket }: WorkerSource, data: string): Promise<void> {
  hub.store.touchActivity(workerId);
  await hub.router.broadcast(workerId, makeTermFrame(data, { ts: now }) as unknown as Record<string, unknown>);
  await hub.appendEvent(workerId, "term", { data });
  await hub.externalRecording?.output(workerId, socket, { type: "term", data });
}

function mismatch({ min, max }: ProtocolRange): ProtocolMismatch {
  return {
    type: "error",
    reason: "protocol_mismatch",
    client_min: min,
    client_max: max,
    server_min: MIN_PROTOCOL_VERSION,
    server_max: MAX_PROTOCOL_VERSION,
  };
}

/** What a worker says about itself. The answer is there only when it cannot stay. */
async function acceptHello(
  { hub, workerId }: WorkerSource,
  hello: Record<string, unknown>,
): Promise<ProtocolMismatch | undefined> {
  const range = readClientProtocolRange(hello);
  const selected = negotiateProtocolVersion(range.min, range.max);
  if (selected === undefined) {
    return mismatch(range);
  }
  const mode = hello.input_mode;
  if (mode !== "hijack" && mode !== "open") {
    return undefined;
  }
  if (hub.connections.setWorkerHello(workerId, mode, selected)) {
    await hub.router.broadcastHijackState(workerId);
  }
  return undefined;
}

/**
 * Take one control message from a worker. What this hub has no use for is let go.
 *
 * @throws {InvalidWorkerFrameError} for a frame that is not what its type
 *   says, before anything of it was stored or shown.
 */
export async function acceptWorkerFrame(
  source: WorkerSource,
  message: Record<string, unknown>,
): Promise<ProtocolMismatch | undefined> {
  const { hub, workerId, socket, now } = source;
  switch (message.type) {
    case "worker_hello":
      return acceptHello(source, message);
    case "snapshot": {
      const screen = workerSnapshotFrame(message, now, hub.outputRules === undefined);
      await hub.externalRecording?.output(workerId, socket, screen);
      if (isForThoseWhoWait(message.req_id)) {
        await hub.showThoseWhoWait(workerId, screen, socket);
      } else {
        await hub.showSnapshot(workerId, screen, socket);
      }
      return undefined;
    }
    case "analysis": {
      const frame = makeAnalysisFrame({
        formatted: textOf(message, "formatted"),
        raw: message.raw ?? null,
        ts: safeFloat(message.ts, now),
      });
      await hub.router.broadcast(workerId, sendable(frame as unknown as Record<string, unknown>));
      return undefined;
    }
    case "status": {
      const status = sendable(coerceWorkerStatusFrame({ ts: now, ...message }));
      await hub.router.broadcast(workerId, status);
      await hub.appendEvent(workerId, "worker_status", { status });
      return undefined;
    }
    default:
      return undefined;
  }
}
