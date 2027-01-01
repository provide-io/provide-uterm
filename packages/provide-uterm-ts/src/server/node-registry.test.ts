//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a registry of servers is told. */

import { setTimeout as wait } from "node:timers/promises";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { type Arrived, OutboundWire } from "../testing/outbound-wire.ts";
import { recording } from "../testing/recording-logger.ts";
import { NOW, serve } from "../testing/served.ts";
import { joinBrowser, joinWorker, WORKER_TOKEN } from "../testing/socket-harness.ts";
import type { Stop } from "./feature.ts";

const wire = new OutboundWire(["registry.example"]);
const OUTBOUND = { resolve: async () => ["10.0.0.1"], dial: wire.dialler(true), ca: wire.ca };
const SECRET = "known-to-the-registry"; // pragma: allowlist secret
let stop: Stop | undefined;
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
});
afterEach(async () => {
  await stop?.();
  stop = undefined;
  vi.useRealTimers();
});

function announcing(settings: Record<string, unknown> = {}, outbound: object = OUTBOUND) {
  const log = recording();
  const governance = {
    registry_webhook_url: "https://registry.example/nodes?key=hunter2",
    registry_webhook_secret: SECRET,
    ...settings,
  };
  const document = { governance, auth: { worker_bearer_token: WORKER_TOKEN }, server: { node_id: "edge-7" } };
  return { ...serve([], document, { outbound, logger: log.logger }), log };
}
// Wait for real I/O without moving the fake heartbeat clock as vi.waitUntil does.
async function told(count: number): Promise<void> {
  const signal = AbortSignal.timeout(3000);
  while (wire.arrived.length < count) await wait(1, undefined, { signal });
}

describe("the registry", () => {
  it("is told at once and every so often how much this server has to do", async () => {
    const { app, hub } = announcing();
    await joinWorker(hub, "w1");
    await joinWorker(hub, "w2");
    await joinBrowser(hub, { workerId: "w1" });
    await joinBrowser(hub, { workerId: "w1" });
    await joinBrowser(hub, { workerId: "w2" });
    stop = await app.start();
    await told(1);
    const { method, target, headers, body } = wire.arrived[0] as Arrived;
    expect([method, target]).toEqual(["POST", "/nodes?key=hunter2"]);
    expect(headers.authorization).toBe(`Bearer ${SECRET}`);
    // It is shown who asks, and has nothing to verify.
    expect(headers).not.toHaveProperty("x-uterm-signature");
    expect(JSON.parse(body)).toEqual({ node_id: "edge-7", active_sessions: 3, worker_count: 2, timestamp: NOW });
    await vi.advanceTimersByTimeAsync(59_999);
    expect(wire.arrived).toHaveLength(1);
    // Until the first one is done with, the next is not due.
    await vi.waitUntil(
      () => {
        vi.advanceTimersByTime(60_000);
        return wire.arrived.length === 2;
      },
      { interval: 1 },
    );
  });

  it("may go without a secret", async () => {
    const { app } = announcing({ registry_webhook_secret: null });
    stop = await app.start();
    await told(1);
    expect(wire.arrived[0]?.headers).not.toHaveProperty("authorization");
  });

  it.each(["thanks", "x".repeat(2 ** 21)])("may answer what it likes", async (body) => {
    wire.answer = () => ({ status: 200, body });
    const { app, log } = announcing();
    stop = await app.start();
    await told(1);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(log.events("node_registry_heartbeat_failed")).toEqual([]);
  });

  it("is told nothing by a server that is at fault, whose log says what failed", async () => {
    const { app, hub, log } = announcing();
    const error = new Error("no clock");
    vi.spyOn(hub, "wallNow").mockImplementation(() => {
      throw error;
    });
    stop = await app.start();
    await vi.waitUntil(() => log.events("background_service_failed").length > 0, { interval: 1 });
    expect(log.events("background_service_failed")).toEqual([{ error: "Error", background_task: "node_registry" }]);
  });

  it("is not missed when it is not there, but for a line in the log", async () => {
    const { app, log } = announcing({}, { ...OUTBOUND, resolve: async () => [] });
    stop = await app.start();
    await vi.waitUntil(() => log.events("node_registry_heartbeat_failed").length > 0, { interval: 1 });
    expect(log.events("node_registry_heartbeat_failed")).toEqual([{ error: expect.stringMatching(/./) }]);
    expect(JSON.stringify(log.lines)).not.toContain("hunter2");
    expect(JSON.stringify(log.lines)).not.toContain(SECRET);
  });

  it("does not hold up a server that ends", async () => {
    const { app, log } = announcing({}, { ...OUTBOUND, resolve: () => new Promise(() => {}) });
    const end = await app.start();
    const before = performance.now();
    await end();
    expect(performance.now() - before).toBeLessThan(1000);
    expect(log.events("node_registry_heartbeat_failed")).toEqual([]);
  });

  it.each([{ registry_webhook_url: null }, { discovery_provider: "none" }])("is nobody with %j", async (settings) => {
    const resolve = vi.fn(OUTBOUND.resolve);
    const { app, log } = announcing(settings, { ...OUTBOUND, resolve });
    stop = await app.start();
    await new Promise((settled) => setImmediate(settled));
    expect(resolve).not.toHaveBeenCalled();
    expect([...log.events("node_registry_heartbeat_failed"), ...log.events("background_service_failed")]).toEqual([]);
  });
});
