//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { SessionHub } from "./session-hub.ts";
import {
  acceptWorkerFrame,
  acceptWorkerOutput,
  InvalidWorkerFrameError,
  type WorkerSource,
  workerSnapshotFrame,
} from "./worker-inbound.ts";

const { hellos: HELLOS } = loadGolden<{
  hellos: Array<{
    name: string;
    hello: Record<string, unknown>;
    client_min: number;
    client_max: number;
    selected: number | null;
  }>;
}>("workerhello_golden.json");

/** A hub with one worker in it, and everything its browsers were sent. */
function connected() {
  const hub = new SessionHub({ wallNow: () => 5 });
  const socket = { sendText: async () => undefined };
  hub.connections.registerWorker("w", socket);
  const seen: Record<string, unknown>[] = [];
  hub.router.broadcast = async (_workerId, message) => void seen.push(message);
  const source: WorkerSource = { hub, workerId: "w", socket, now: 7 };
  const events = () => [...(hub.registry.get("w")?.events ?? [])].map(({ type, data }) => ({ type, data }));
  return { hub, source, seen, events };
}

describe("building the frame a worker's snapshot becomes", () => {
  it("fills in every field a connector left out, as the reference's builder does", () => {
    // `raw_tail` is the tell: no connector sets it, and it is on the wire for
    // every snapshot because the frame is built here rather than there.
    expect(workerSnapshotFrame({}, 42)).toEqual({
      type: "snapshot",
      screen: "",
      cursor: { x: 0, y: 0 },
      cols: 80,
      rows: 25,
      screen_hash: "",
      cursor_at_end: true,
      has_trailing_space: false,
      prompt_detected: null,
      raw_tail: null,
      // Null, not 0: a connector that reports no ingest counters is saying
      // "this build cannot tell you", which must stay distinguishable from a
      // worker reporting a genuine zero bytes read.
      chunks_read: null,
      bytes_read: null,
      ts: 42,
    });
  });

  it.each([["3"], [1.5], [true]])("drops a count that is not an integer, %j, rather than guessing", (value) => {
    expect(workerSnapshotFrame({ chunks_read: value, bytes_read: value }, 0)).toMatchObject({
      chunks_read: null,
      bytes_read: null,
    });
  });

  it.each([
    [{ load: Number.NaN }, "a number that is not finite"],
    [{ text: "\ud800" }, "half a character"],
    [{ "\udfff": 1 }, "half a character"],
  ])("refuses what no viewer can be sent, %j, also from a connector of this process", async (raw, problem) => {
    const { source, seen } = connected();
    for (const type of ["analysis", "status"]) {
      await expect(acceptWorkerFrame(source, { type, raw })).rejects.toThrow(new InvalidWorkerFrameError(problem));
    }
    expect(seen).toEqual([]);
  });

  it("refuses a size that would render as nothing, rather than passing it on", () => {
    const frame = workerSnapshotFrame({ cols: 0, rows: "many", ts: "soon" }, 7);
    expect(frame).toMatchObject({ cols: 80, rows: 25, ts: 7 });
  });

  it("keeps what a connector did set", () => {
    const frame = workerSnapshotFrame(
      {
        screen: "hi",
        cursor: { x: 2, y: 3 },
        cols: 100,
        rows: 40,
        screen_hash: "abc",
        cursor_at_end: false,
        has_trailing_space: true,
        prompt_detected: { prompt_id: "p" },
        raw_tail: "t",
        chunks_read: 3,
        bytes_read: 4096,
        ts: 9,
      },
      0,
    );
    expect(frame).toEqual({
      type: "snapshot",
      screen: "hi",
      cursor: { x: 2, y: 3 },
      cols: 100,
      rows: 40,
      screen_hash: "abc",
      cursor_at_end: false,
      has_trailing_space: true,
      prompt_detected: { prompt_id: "p" },
      raw_tail: "t",
      // Forwarded from the worker, not recomputed here: only the worker's own
      // reader loop can count what it ingested before any emulator work.
      chunks_read: 3,
      bytes_read: 4096,
      ts: 9,
    });
  });

  it.each([
    ["cursor: not an object", { cursor: [1, 2] }],
    ["cursor: not an integer", { cursor: { x: "abc" } }],
    ["cursor: not an integer", { cursor: { x: 1.5 } }],
    ["prompt_detected: not an object", { prompt_detected: "yes" }],
    ["raw_tail: not a text", { raw_tail: 3 }],
  ])("refuses what is not what its field says: %s", (problem, message) => {
    expect(() => workerSnapshotFrame(message, 0)).toThrow(new InvalidWorkerFrameError(problem));
  });

  it("reads a cursor as the reference's model does, and leaves out none that was sent as none", () => {
    expect(workerSnapshotFrame({ cursor: { x: " 3 ", y: true } }, 0).cursor).toEqual({ x: 3, y: 1 });
    expect(workerSnapshotFrame({ cursor: null }, 0).cursor).toBeNull();
  });
});

describe("what a worker prints", () => {
  it("goes to the browsers and into the events", async () => {
    const { source, seen, events } = connected();
    await acceptWorkerOutput(source, "ls\r\n");
    expect(seen).toEqual([{ type: "term", data: "ls\r\n", ts: 7 }]);
    expect(events()).toEqual([{ type: "term", data: { data: "ls\r\n" } }]);
  });
});

describe("a worker's frames", () => {
  it("store a screen, and show it with its place among the events", async () => {
    const { hub, source, seen, events } = connected();
    await acceptWorkerFrame(source, { type: "snapshot", screen: "$ " });
    expect(seen).toMatchObject([{ type: "snapshot", screen: "$ ", event_seq: 1 }]);
    expect(events()).toMatchObject([{ type: "snapshot", data: { screen: "$ " } }]);
    // One from a worker that has been replaced since is not.
    await acceptWorkerFrame({ ...source, socket: { sendText: async () => undefined } }, { type: "snapshot" });
    expect(seen).toHaveLength(1);
    expect(await hub.getLastSnapshot("w")).toMatchObject({ screen: "$ " });
  });

  it("show an analysis, and what is no text in it as the reference writes it", async () => {
    const { source, seen, events } = connected();
    await acceptWorkerFrame(source, { type: "analysis", formatted: null });
    await acceptWorkerFrame(source, { type: "analysis", raw: { a: 1 }, ts: 3 });
    expect(seen).toEqual([
      { type: "analysis", formatted: "None", raw: null, ts: 7 },
      { type: "analysis", formatted: "", raw: { a: 1 }, ts: 3 },
    ]);
    expect(events()).toEqual([]);
  });

  it("show a status and keep it", async () => {
    const { source, seen, events } = connected();
    await acceptWorkerFrame(source, { type: "status", state: "busy" });
    const status = { type: "status", state: "busy", ts: 7 };
    expect(seen).toEqual([status]);
    expect(events()).toEqual([{ type: "worker_status", data: { status } }]);
  });

  it("are let go when nothing here has a use for them", async () => {
    const { source, seen, events } = connected();
    expect(await acceptWorkerFrame(source, { type: "hello" })).toBeUndefined();
    expect(await acceptWorkerFrame(source, {})).toBeUndefined();
    expect([seen, events()]).toEqual([[], []]);
  });
});

describe("a worker's hello", () => {
  it.each(HELLOS)("$name", async ({ hello, client_min, client_max, selected }) => {
    const { hub, source } = connected();
    const answer = await acceptWorkerFrame(source, { type: "worker_hello", ...hello, input_mode: "open" });
    expect(answer).toEqual(
      selected === null
        ? { type: "error", reason: "protocol_mismatch", client_min, client_max, server_min: 1, server_max: 1 }
        : undefined,
    );
    expect(hub.registry.get("w")?.inputMode).toBe(selected === null ? "hijack" : "open");
  });

  it("changes nothing with a mode there is none of, or a decided one", async () => {
    const { hub, source } = connected();
    let told = 0;
    hub.router.broadcastHijackState = async () => {
      told += 1;
    };
    await acceptWorkerFrame(source, { type: "worker_hello", input_mode: "sideways" });
    const state = hub.registry.get("w");
    if (state === undefined) throw new Error("state");
    state.inputModeSetByOperator = true;
    await acceptWorkerFrame(source, { type: "worker_hello", input_mode: "open" });
    expect([state.inputMode, told]).toEqual(["hijack", 0]);
    await acceptWorkerFrame(source, { type: "worker_hello", input_mode: "hijack" });
    expect(told).toBe(1);
  });
});
