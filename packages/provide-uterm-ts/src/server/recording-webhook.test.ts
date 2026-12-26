//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Recordings that a service of the operator's keeps. */

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { type Answer, OutboundWire } from "../testing/outbound-wire.ts";
import { recording } from "../testing/recording-logger.ts";
import { MAX_WAITING_BYTES, MAX_WAITING_WRITES, WebhookRecordingStore } from "./recording-webhook.ts";

const SECRET = "hunter2-hunter2"; // pragma: allowlist secret
const URL_ = `https://ops:${SECRET}@rec.example/in`;

const wire = new OutboundWire(["rec.example"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

function keeping(more: Partial<ConstructorParameters<typeof WebhookRecordingStore>[0]> = {}) {
  const log = recording();
  const lost: string[] = [];
  const store = new WebhookRecordingStore({
    resolve: async () => ["10.0.0.1"],
    dial: wire.dialler(true),
    ca: wire.ca,
    url: URL_,
    secret: "s3", // pragma: allowlist secret
    timeoutS: 5,
    logger: log.logger,
    onMetric: (name) => lost.push(name),
    ...more,
  });
  return { store, log, lost };
}

/** What was posted, in order. */
const posted = () => wire.arrived.filter(({ method }) => method === "POST").map(({ body }) => JSON.parse(body));

/** A service that answers nothing until it is told to. */
function holding() {
  let release = () => {};
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  return { resolve: () => held.then(() => ["10.0.0.1"]), release };
}

describe("what is recorded", () => {
  it("goes to the service in the order it happened, with the secret", async () => {
    const { store, log, lost } = keeping();
    await store.startSession("s1", { instance: "one" });
    await store.appendEvents("s1", [{ ts: 1, event: "read", data: { screen: "\u00e9" } }]);
    await store.endSession("s1");
    await store.retireSession("s1");
    await store.close();
    expect(posted()).toEqual([
      { session_id: "s1", action: "start", metadata: { instance: "one" } },
      { session_id: "s1", action: "append", events: [{ ts: 1, event: "read", data: { screen: "\u00e9" } }] },
      { session_id: "s1", action: "end" },
      { session_id: "s1", action: "retire" },
    ]);
    for (const { target, headers } of wire.arrived) {
      expect(target).toBe("/in");
      expect(headers).toMatchObject({ authorization: "Bearer s3", "content-type": "application/json" });
    }
    expect([log.lines, lost]).toEqual([[], []]);
  });

  it.each([null, ""])("goes without one when there is none: %j", async (secret) => {
    const { store } = keeping({ secret, url: "https://rec.example/in" });
    await store.endSession("s1");
    await store.close();
    expect(wire.arrived[0]?.headers).not.toHaveProperty("authorization");
  });

  it("is what it was when it was handed over", async () => {
    const { store } = keeping();
    const events = [{ event: "read" }];
    await store.appendEvents("s1", events);
    events[0] = { event: "changed" };
    await store.close();
    expect(posted()[0].events).toEqual([{ event: "read" }]);
  });

  it("keeps no session waiting for the service", async () => {
    const { resolve, release } = holding();
    const { store } = keeping({ resolve });
    await store.startSession("s1", {});
    await store.appendEvents("s1", []);
    expect(wire.arrived).toEqual([]);
    release();
    await store.close();
    expect(posted().map(({ action }) => action)).toEqual(["start", "append"]);
  });

  it.each<[string, Answer]>([
    ["HTTP 300", () => ({ status: 300, body: SECRET })],
    ["HTTP 503", () => ({ status: 503, body: SECRET })],
  ])("is lost when it is not taken, and that is said: %s", async (error, answer) => {
    wire.answer = answer;
    const { store, log, lost } = keeping();
    await store.endSession("s1");
    await store.close();
    expect(log.lines).toEqual([
      {
        level: "warn",
        event: "recording_webhook_write_failed",
        fields: { session_id: "s1", action: "end", url: "https://***@rec.example/in", error },
      },
    ]);
    expect(lost).toEqual(["recording_webhook_writes_lost_total"]);
  });

  it("goes on after one that was lost, and quotes no credentials", async () => {
    let isThere = false;
    const { store, log } = keeping({
      resolve: async () => {
        clearEgressCache();
        return isThere ? ["10.0.0.1"] : ["169.254.169.254"];
      },
    });
    await store.startSession("s1", {});
    await vi.waitFor(() => expect(log.events("recording_webhook_write_failed")).toHaveLength(1));
    isThere = true;
    clearEgressCache();
    await store.endSession("s1");
    await store.close();
    expect(posted().map(({ action }) => action)).toEqual(["end"]);
    expect(JSON.stringify(log.lines)).not.toContain(SECRET);
  });

  it("is dropped when too much of it waits", async () => {
    const { resolve, release } = holding();
    const { store, log, lost } = keeping({ resolve });
    // So many connections one after the other would take their time.
    wire.unreachable.add("10.0.0.1");
    for (let i = 0; i < MAX_WAITING_WRITES + 2; i += 1) {
      await store.endSession("s1");
    }
    expect(lost).toHaveLength(2);
    expect(log.lines[0]).toEqual({
      level: "warn",
      event: "recording_webhook_write_dropped",
      fields: { session_id: "s1", action: "end" },
    });
    release();
    await vi.waitFor(() => expect(wire.dialled).toHaveLength(MAX_WAITING_WRITES));
    // There is room again.
    wire.unreachable.clear();
    await store.endSession("s1");
    await store.close();
    expect(posted()).toHaveLength(1);
  });

  it("is dropped when what waits is too long", async () => {
    const { resolve, release } = holding();
    const { store, lost } = keeping({ resolve });
    const around = JSON.stringify({ session_id: "s1", action: "append", events: [{ x: "" }] }).length;
    const half = [{ x: "a".repeat(MAX_WAITING_BYTES / 2 - around) }];
    await store.appendEvents("s1", half);
    await store.appendEvents("s1", half);
    expect(lost).toHaveLength(0);
    await store.endSession("s1");
    expect(lost).toHaveLength(1);
    release();
    // What went out makes room. It is seen when all of it is written.
    await store.recordingMeta("s1");
    await store.endSession("s1");
    await store.close();
    expect(posted().map(({ action }) => action)).toEqual(["append", "append", "end"]);
    expect(lost).toHaveLength(1);
  });

  it("is given up some time after the server ends", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const { store, log, lost } = keeping({ dial: () => new Promise(() => {}), timeoutS: 90 });
      await store.startSession("s1", {});
      await store.endSession("s1");
      const closed = vi.fn();
      const closing = store.close().then(closed);
      await vi.advanceTimersByTimeAsync(9_999);
      expect(closed).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      await closing;
      expect(log.events("recording_webhook_write_failed").map(({ error }) => error)).toEqual(["given up", "given up"]);
      expect(lost).toHaveLength(2);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("what is asked back", () => {
  const { answer_limit: limits } = loadGolden<{
    answer_limit: { webhook: string; body: string; padded_to: number; taken: boolean }[];
  }>("webhookanswers_golden.json");
  const rows = limits.filter(({ webhook }) => webhook === "recording");

  it("replays every row", () => expect(rows).toHaveLength(3));

  it.each(rows)("may be $padded_to bytes long: $taken", async ({ body, padded_to, taken }) => {
    wire.answer = () => ({ body: body.padEnd(padded_to) });
    expect((await keeping().store.recordingMeta("s1")).exists).toBe(taken);
  });

  it("is asked for by the session's name, with the secret", async () => {
    wire.answer = () => ({ body: '{"exists": true, "size_bytes": 7, "more": "no"}' });
    const { store } = keeping();
    expect(await store.recordingMeta("a/b?c")).toEqual({ session_id: "a/b?c", exists: true, size_bytes: 7 });
    const [{ method, target, headers }] = wire.arrived as [(typeof wire.arrived)[0]];
    expect([method, target, headers.authorization]).toEqual(["GET", "/in/a%2Fb%3Fc/meta", "Bearer s3"]);
  });

  it.each([
    ["[]", {}],
    ["null", {}],
    ["no", {}],
    ['{"exists": 1, "size_bytes": -1}', {}],
    ['{"exists": "true", "size_bytes": 1.5}', {}],
    ['{"size_bytes": 3}', { size_bytes: 3 }],
  ])("is no recording unless it says so: %s", async (body, found) => {
    wire.answer = () => ({ body });
    expect(await keeping().store.recordingMeta("s1")).toEqual({
      session_id: "s1",
      exists: false,
      size_bytes: 0,
      ...found,
    });
  });

  it.each([
    [{}, "?limit=200"],
    [{ limit: 5, offset: 0, event: "read" }, "?limit=5&offset=0&event=read"],
    [{ limit: 9999, offset: null, event: "" }, "?limit=500"],
    [{ limit: 1, event: null }, "?limit=1"],
  ])("is as much of it as was asked for: %j", async (query, asked) => {
    wire.answer = () => ({ body: '{"entries": []}' });
    expect(await keeping().store.getEntries("s1", query)).toEqual([]);
    expect(wire.arrived.map(({ target }) => target)).toEqual([`/in/s1/entries${asked}`]);
  });

  it("holds entries, and nothing else, and no more than that", async () => {
    wire.answer = () => ({ body: '{"entries": [1, null, "a", [], {"event": "a"}, {"event": "b"}, {"event": "c"}]}' });
    expect(await keeping().store.getEntries("s1", { limit: 2 })).toEqual([{ event: "a" }, { event: "b" }]);
    for (const body of ['{"entries": {"event": "a"}}', "[]", "{}", "null"]) {
      wire.answer = () => ({ body });
      expect(await keeping().store.getEntries("s1")).toEqual([]);
    }
  });

  it("is empty when the service does not answer, and that is said", async () => {
    wire.answer = () => ({ status: 201, body: '{"entries": [{"event": "a"}]}' });
    const { store, log, lost } = keeping();
    expect(await store.getEntries("s1")).toEqual([]);
    expect(log.lines).toEqual([
      {
        level: "warn",
        event: "recording_webhook_read_failed",
        fields: { session_id: "s1", url: "https://***@rec.example/in", error: "HTTP 201" },
      },
    ]);
    expect(lost).toEqual([]);
  });

  it("holds what was recorded before it was asked", async () => {
    wire.answer = ({ method }) => ({ body: method === "GET" ? '{"exists": true}' : "" });
    const { store } = keeping();
    await store.startSession("s1", {});
    await store.recordingMeta("s1");
    expect(wire.arrived.map(({ method }) => method)).toEqual(["POST", "GET"]);
  });

  it("waits only so long for that", async () => {
    let asked = 0;
    const { store } = keeping({
      timeoutS: 0.2,
      resolve: async () => {
        asked += 1;
        return asked === 1 ? new Promise<string[]>(() => {}) : ["10.0.0.1"];
      },
    });
    wire.answer = () => ({ body: '{"exists": true}' });
    for (let i = 0; i < 20; i += 1) {
      await store.endSession("s1");
    }
    const began = performance.now();
    expect((await store.recordingMeta("s1")).exists).toBe(true);
    expect(performance.now() - began).toBeLessThan(2000);
    await store.close();
  });

  it("is no file", async () => expect(await keeping().store.getPath()).toBeNull());
});
