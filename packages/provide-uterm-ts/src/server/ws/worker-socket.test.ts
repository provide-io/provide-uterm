//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the hub makes of a worker that connects, and of what it sends. */

import { afterEach, describe, expect, it, vi } from "vitest";
import { workerArrival } from "../../hub/index.ts";
import type { Logger } from "../../telemetry/index.ts";
import { loadGolden, loadSpec, must } from "../../testing/golden.ts";
import { FakeSocket, joinBrowser, joinWorker, settled, WORKER_TOKEN } from "../../testing/socket-harness.ts";
import type { AppServices, RouteCall } from "../feature.ts";
import { SessionHub, type SessionHubOptions } from "../session-hub.ts";
import { TERMINAL_SOCKETS } from "../terminal-sockets.ts";
import type { SocketHandler } from "./connection.ts";
import { presentedWorkerToken, serveWorker } from "./worker-socket.ts";

const { worker_admission: ADMISSION } = loadGolden<{
  worker_admission: {
    allow_workers_without_token: boolean;
    hub_token: string | null;
    presented: string | null;
    worker: boolean;
  }[];
}>("security_identity_golden.json");

const { inactive } = loadGolden<{
  inactive: { name: string; stands: string | null; closed: { code: number; reason: string }[] }[];
}>("hub_connection_golden.json");

const {
  worker: FRAMES,
  still_here: STILL_HERE,
  activity: ACTIVITY,
  now: NOW,
} = loadGolden<{
  worker: { name: string; payload: string; closed: number | null; viewer: Record<string, unknown>[] }[];
  still_here: string;
  activity: { door: string; name: string; sent: string | null; counts: boolean }[];
  now: number;
}>("workerframes_golden.json");

/** A hub, and what it counted. */
function build(options: SessionHubOptions = {}) {
  const metrics: string[] = [];
  const hijacks: [string, boolean, string | undefined][] = [];
  const hub = new SessionHub({
    workerToken: WORKER_TOKEN,
    onMetric: (name) => void metrics.push(name),
    onHijackChanged: (workerId, enabled, owner) => void hijacks.push([workerId, enabled, owner]),
    ...options,
  });
  return { hub, metrics, hijacks };
}

it.each(ACTIVITY.filter(({ door }) => door === "worker"))("keeps its session, or does not: $name", async (row) => {
  let clock = 0;
  const { hub } = build({ now: () => clock });
  const browser = await joinBrowser(hub);
  const last = () => hub.registry.get("w1")?.lastActivityAt;
  clock = 1;
  const worker = await joinWorker(hub);
  expect(last()).toBe(1);
  clock = 2;
  if (row.sent !== null) {
    await worker.type(row.sent);
  }
  expect(last() === clock || row.sent === null).toBe(row.counts);
  await worker.leave();
  await browser.leave();
});

const hello = { type: "worker_hello", input_mode: "hijack", protocol_version: 1 };

afterEach(() => {
  vi.useRealTimers();
});

describe("letting a worker in", () => {
  it.each(ADMISSION)("$hub_token, presented $presented, without one $allow_workers_without_token", async (row) => {
    const { hub } = build({ workerToken: row.hub_token, allowWorkersWithoutToken: row.allow_workers_without_token });
    const headers = row.presented === null ? {} : { authorization: `Bearer ${row.presented}` };
    const call = { params: { worker_id: "w1" }, request: new Request("http://127.0.0.1/", { headers }) };
    const opened = await TERMINAL_SOCKETS.sockets?.[0]?.open({ hub } as AppServices, call as unknown as RouteCall);
    if (!row.worker) {
      expect(opened).toMatchObject({ status: 401 });
      return;
    }
    const worker = new FakeSocket().serve(opened as SocketHandler);
    await settled();
    expect(hub.registry.get("w1")?.workerWs).toBe(worker);
    await worker.leave();
  });

  it.each([
    [null, ""],
    ["Bearer  x ", "x"],
    ["bearer x", ""],
    ["Basic x", ""],
  ])("reads the credential in %j", (header, token) => {
    expect(presentedWorkerToken(header)).toBe(token);
  });

  it("leaves the newer of two connections in place, whichever is ready first", async () => {
    const info = vi.fn();
    const { hub } = build({ logger: { info } as unknown as Logger });
    const older = workerArrival();
    const newer = await joinWorker(hub);
    const late = new FakeSocket().serve((connection) => serveWorker(hub, "w1", connection, older));
    await settled();
    expect(late.closed).toEqual({ code: 4409, reason: "another connection of this worker took over" });
    const event = "worker_replaced_before_registration";
    const diagnostics = loadSpec<Record<string, Record<string, never>>>("tunnel_diagnostics.json");
    expect(info).toHaveBeenCalledWith(diagnostics[event], event);
    expect(hub.registry.get("w1")?.workerWs).toBe(newer);
    await newer.leave();
  });

  it.each(inactive)("closes one that is not the worker's any more: $name", async ({ stands, closed }) => {
    const { hub } = build();
    const worker = await joinWorker(hub);
    if (stands !== null) {
      await joinWorker(hub);
    } else {
      must(hub.registry.get("w1"), "the worker").workerWs = undefined;
      await worker.type("still here");
    }
    // Without a word, the end of the conversation closes it.
    expect([worker.closed ?? { code: 1000, reason: "" }]).toEqual(closed);
    await worker.leave();
  });

  it("refuses one more than the hub holds", async () => {
    const { hub } = build({ maxWorkers: 1 });
    const first = await joinWorker(hub, "w1");
    const second = await joinWorker(hub, "w2");
    expect(second.closed).toEqual({ code: 1008, reason: "worker capacity exceeded" });
    expect(first.closed).toBeUndefined();
    await first.leave();
  });

  it("does not take a fault of the hub's for a refusal", async () => {
    const { hub } = build();
    vi.spyOn(hub.connections, "registerWorker").mockImplementation(() => {
      throw new Error("fault");
    });
    const worker = await joinWorker(hub);
    await expect(worker.leave()).rejects.toThrow("fault");
  });
});

describe("a worker that is connected", () => {
  it("is asked for its screen, and its browsers are told of it", async () => {
    const { hub } = build();
    const browser = await joinBrowser(hub);
    browser.news();
    const worker = await joinWorker(hub);
    expect(worker.received).toMatchObject([{ type: "snapshot_req" }]);
    expect(browser.news()).toMatchObject([{ type: "worker_connected", worker_id: "w1" }]);
    await worker.say(hello);
    await worker.type("hello world");
    expect(browser.news()).toContainEqual({ type: "data", data: "hello world" });
    await worker.leave();
    expect(browser.news()).toMatchObject([{ type: "worker_disconnected", worker_id: "w1" }]);
    await browser.leave();
    expect(hub.registry.get("w1")).toBeUndefined();
  });

  it("is told apart from the one before it", async () => {
    const { hub, metrics } = build();
    const first = await joinWorker(hub);
    const browser = await joinBrowser(hub);
    const second = await joinWorker(hub);
    browser.news();
    await first.type("late");
    expect(browser.news()).toEqual([]);
    await first.leave();
    expect(browser.news()).toEqual([]);
    expect(metrics).not.toContain("ws_disconnect_worker_total");
    await second.type("now");
    expect(browser.news()).toEqual([{ type: "data", data: "now" }]);
    await second.leave();
    expect(metrics).toEqual(expect.arrayContaining(["ws_disconnect_total", "ws_disconnect_worker_total"]));
    await browser.leave();
  });

  it.each([false, true])(
    "takes the hijack with it when it leaves, unless another has its place: %s",
    async (replaced) => {
      const { hub, hijacks } = build();
      const worker = await joinWorker(hub);
      await worker.say(hello);
      const browser = await joinBrowser(hub);
      await browser.say({ type: "hijack_request" });
      expect(hijacks).toEqual([["w1", true, "dashboard"]]);
      browser.news();
      const next = replaced ? await joinWorker(hub) : undefined;
      await worker.leave();
      expect(hijacks.slice(1)).toEqual(replaced ? [] : [["w1", false, undefined]]);
      expect(browser.of("hijack_state")).toMatchObject(replaced ? [] : [{ hijacked: false }]);
      expect(must(hub.registry.get("w1"), "the worker").hijackOwner !== undefined).toBe(replaced);
      await next?.leave();
      await browser.leave();
    },
  );

  it("goes when its stream cannot be read", async () => {
    const worker = await joinWorker(build().hub);
    await worker.type("\x10x");
    expect(worker.closed).toEqual({ code: 1003, reason: "invalid control prefix" });
    await worker.leave();
  });

  it("goes when it speaks another protocol", async () => {
    const worker = await joinWorker(build().hub);
    worker.news();
    await worker.say({ ...hello, protocol_version: 99 });
    expect(worker.closed).toEqual({ code: 1002, reason: "protocol_mismatch" });
    expect(worker.news()).toMatchObject([{ type: "error", reason: "protocol_mismatch" }]);
    await worker.leave();
  });

  it.each([
    [false, undefined, []],
    [true, { code: 1003, reason: "invalid_frame" }, [{ type: "error", reason: "invalid_frame" }]],
  ])("may send a frame that is none: ending it is %s", async (rejects, closed, told) => {
    const { hub, metrics } = build({ rejectInvalidWorkerFrames: rejects });
    const worker = await joinWorker(hub);
    worker.news();
    await worker.say({ type: "snapshot", raw_tail: 7 });
    expect(metrics).toContain("ws_worker_frame_invalid_total");
    expect(worker.closed).toEqual(closed);
    expect(worker.news()).toEqual(told);
    await worker.leave();
  });

  it.each(["acceptWorkerOutput", "acceptWorkerFrame"])("does not take a fault for its own: %s", async (what) => {
    const { hub } = build();
    const worker = await joinWorker(hub);
    vi.spyOn(hub.router, "broadcast").mockRejectedValueOnce(new Error("fault"));
    vi.spyOn(hub.connections, "setWorkerHello").mockImplementation(() => {
      throw new Error("fault");
    });
    await (what === "acceptWorkerOutput" ? worker.type("x") : worker.say(hello));
    await expect(worker.leave()).rejects.toThrow("fault");
  });

  it("loses a lease that has run out", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    let clock = 1000;
    const { hub } = build({ now: () => clock });
    const worker = await joinWorker(hub);
    const browser = await joinBrowser(hub);
    await browser.say({ type: "hijack_request" });
    clock += 46;
    const looked = vi.spyOn(hub.lease, "cleanupExpired");
    browser.news();
    vi.advanceTimersByTime(1000);
    // Not again before that is done.
    vi.advanceTimersByTime(1000);
    expect(looked).toHaveBeenCalledTimes(2);
    await settled();
    expect(browser.of("hijack_state")).toMatchObject([{ hijacked: false }]);
    looked.mockRejectedValue(new Error("fault"));
    vi.advanceTimersByTime(1000);
    await settled();
    await worker.leave();
    await browser.leave();
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe("a frame no worker should send", () => {
  // An integer past the largest double is infinite here, where Python reads all
  // of its digits, and a stream with an infinite number in it is closed.
  const unlike = FRAMES.map((row) =>
    row.name === "a time beyond a double" ? { ...row, closed: 1003, viewer: [] } : row,
  );
  it.each(unlike)("$name", async ({ payload, closed, viewer }) => {
    const { hub } = build({ wallNow: () => NOW });
    const worker = await joinWorker(hub);
    const browser = await joinBrowser(hub, { role: "operator" });
    browser.news();
    const length = new TextEncoder().encode(payload).length.toString(16).padStart(8, "0");
    await worker.type(`\x10\x02${length}:${payload}`);
    await worker.type(STILL_HERE);
    const seen = browser.news();
    expect(worker.closed?.code ?? null).toBe(closed);
    if (closed === null) {
      expect(seen.pop()).toEqual({ type: "data", data: STILL_HERE });
    } else {
      expect(seen.pop()?.type).toBe("worker_disconnected");
    }
    expect(seen).toEqual(viewer);
    await worker.leave();
    await browser.leave();
  });
});
