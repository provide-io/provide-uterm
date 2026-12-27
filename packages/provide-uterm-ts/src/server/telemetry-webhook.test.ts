//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a service that watches over sessions is told. */

import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import type { WorkerTermState } from "../hub/index.ts";
import { verifyWebhookSignature } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { type Arrived, OutboundWire } from "../testing/outbound-wire.ts";
import { recording } from "../testing/recording-logger.ts";
import { ADMIN, ask, bearer, NOW, serve } from "../testing/served.ts";
import { joinBrowser, joinWorker, WORKER_TOKEN } from "../testing/socket-harness.ts";
import { type TelemetryEvent, TelemetryWebhook } from "./telemetry-webhook.ts";

const DENIED = loadGolden<{
  denied_telemetry: { cases: { event: Omit<TelemetryEvent, "timestamp">; path: string; status: number }[] };
}>("reports_golden.json").denied_telemetry.cases;

const URL_ = "https://fleet.example/events?key=hunter2";
const wire = new OutboundWire(["fleet.example"]);
const OUTBOUND = { resolve: async () => ["10.0.0.1"], dial: wire.dialler(true), ca: wire.ca };
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});
afterEach(() => {
  vi.restoreAllMocks();
});

const event = (name: string): TelemetryEvent => ({
  event_type: name,
  worker_id: "w1",
  principal: null,
  role: null,
  metadata: {},
  timestamp: NOW,
});
const told = () => wire.arrived.map(({ body }) => JSON.parse(body).event_type);

function webhook(more: object = {}) {
  const log = recording();
  const service = { ...OUTBOUND, url: URL_, timeoutS: 5, now: () => NOW, ...more };
  return { log, sink: new TelemetryWebhook(service, log.logger) };
}

describe("the telemetry webhook", () => {
  it("is told one event after the other, signed as of when it happened", async () => {
    let now = NOW;
    const secret = "shared-by-both"; // pragma: allowlist secret
    const { sink } = webhook({ secret, now: () => now++ });
    sink.emit({ ...event("first"), principal: "ada", role: "admin", metadata: { lease_s: 90 } });
    sink.emit(event("second"));
    sink.emit(event("third"));
    now = NOW + 100;
    await sink.drain();
    expect(told()).toEqual(["first", "second", "third"]);
    const { body, headers } = wire.arrived[1] as Arrived;
    expect(headers["x-uterm-timestamp"]).toBe(String(NOW + 1));
    const signed = [headers["x-uterm-signature"], headers["x-uterm-timestamp"]] as [string, string];
    expect(verifyWebhookSignature(secret, Buffer.from(body), ...signed, { now: NOW })).toBe(true);
    expect(JSON.parse(wire.arrived[0]?.body as string)).toEqual({
      event_type: "first",
      worker_id: "w1",
      principal: "ada",
      role: "admin",
      metadata: { lease_s: 90 },
      timestamp: NOW,
    });
    // And again, once there is something again.
    sink.emit(event("fourth"));
    await sink.drain();
    expect(told()).toHaveLength(4);
  });

  it("loses what cannot be delivered, and goes on", async () => {
    let failures = 1;
    const resolve = async () => {
      if (failures-- > 0) {
        throw new Error("no such name");
      }
      return ["10.0.0.1"];
    };
    wire.answer = () => ({ status: 500, body: "x".repeat(2 ** 21) });
    const { sink, log } = webhook({ resolve });
    sink.emit(event("lost"));
    sink.emit(event("taken"));
    await sink.drain();
    expect(told()).toEqual(["taken"]);
    expect(log.lines).toEqual([
      { level: "debug", event: "telemetry_webhook_failed", fields: { error: expect.any(String) } },
    ]);
    expect(JSON.stringify(log.lines)).not.toContain("hunter2");
  });

  it("loses what is too much while it is behind, and says so once each time", async () => {
    let answer = (_addresses: string[]) => {};
    const resolve = () =>
      new Promise<string[]>((resolved) => {
        answer = resolved;
      });
    // Nobody is there, which makes for short work of so many.
    const dial = () => Promise.reject(new Error("nobody"));
    const { sink, log } = webhook({ resolve, dial });
    const tried = () => log.events("telemetry_webhook_failed").length;
    const warned = () => log.events("telemetry_events_dropped");
    // One on its way, and the rest of them waiting.
    for (let count = 0; count < 1 + 1024; count += 1) {
      sink.emit(event(`e${count}`));
    }
    expect(warned()).toEqual([]);
    sink.emit(event("lost"));
    expect(warned()).toHaveLength(1);
    sink.emit(event("lost"));
    expect(warned()).toEqual([{ reason: "webhook_is_behind" }]);
    answer(["10.0.0.1"]);
    // Once it catches up it takes more, until it is behind again.
    await vi.waitUntil(() => tried() > 1, { interval: 1 });
    expect(JSON.stringify(log.lines)).not.toContain("nobody");
    for (let count = 0; count < 1100; count += 1) {
      sink.emit(event("again"));
    }
    expect(warned()).toHaveLength(2);
    await sink.drain();
    // Those of before, and one at least of those that came then.
    expect(tried()).toBeGreaterThan(1 + 1024);
  });

  it("does not hold up the end of the server for long", async () => {
    const log = recording();
    // The service has all the time there is for its answer, and the server that ends has not.
    const times = [3600];
    const service = {
      ...OUTBOUND,
      url: URL_,
      now: () => NOW,
      resolve: () => new Promise<string[]>(() => {}),
      get timeoutS() {
        return times.shift() ?? 0.05;
      },
    };
    const sink = new TelemetryWebhook(service, log.logger);
    sink.emit(event("one"));
    sink.emit(event("two"));
    await sink.drain();
    expect(log.events("telemetry_webhook_drain_timed_out")).toEqual([{ undelivered: 2 }]);
  });

  it("is over with what there is to tell", async () => {
    const { sink, log } = webhook({ timeoutS: 0.05 });
    await sink.drain();
    await new Promise((resolve) => setTimeout(resolve, 80));
    expect(log.lines).toEqual([]);
  });
});

/** A server that tells `events` what happens. */
async function watched(document: Record<string, unknown> = {}) {
  const auth = { ...JWT_AUTH, worker_bearer_token: WORKER_TOKEN };
  const sessions = [
    { session_id: "w1", owner: "op", visibility: "public" },
    { session_id: "private", owner: "ada", visibility: "private" },
  ];
  const server = serve(sessions, { auth, ...document });
  const events: TelemetryEvent[] = [];
  const telemetry = { emit: (one: TelemetryEvent) => void events.push(one), drain: vi.fn(async () => {}) };
  Object.assign(server.hub, { telemetry });
  /** What happened since this was last asked, each as its name, what it is about, and who did it. */
  const news = () =>
    events.splice(0).map(({ event_type, principal, role, metadata }) => [event_type, principal, role, metadata]);
  return { ...server, events, news, telemetry };
}

describe("the server tells it", () => {
  it("of workers and browsers, and of the dashboard's lease", async () => {
    const { hub, events, news } = await watched();
    const worker = await joinWorker(hub);
    expect(events).toEqual([{ ...event("session.registered"), metadata: { session_type: "worker" } }]);
    news();
    const browser = await joinBrowser(hub, { role: "operator" });
    expect(news()).toEqual([["session.registered", null, "operator", { session_type: "browser" }]]);
    (hub.registry.get("w1") as WorkerTermState).inputMode = "hijack";
    await browser.leave();
    expect(news()).toEqual([["session.disconnected", null, null, { session_type: "browser" }]]);
    const admin = await joinBrowser(hub);
    news();
    await admin.say({ type: "hijack_request" });
    expect(news()).toEqual([["hijack.acquired", null, null, { hijack_type: "dashboard", lease_s: 45 }]]);
    await admin.say({ type: "hijack_release" });
    await admin.say({ type: "hijack_release" });
    expect(news()).toEqual([["hijack.released", null, null, { hijack_type: "dashboard" }]]);
    await admin.leave();
    await worker.leave();
    expect(news()).toHaveLength(1);
  });

  it("of a lease taken over REST, and of leases that ran out", async () => {
    const server = await watched();
    const { hub, news } = server;
    await joinWorker(hub);
    (hub.registry.get("w1") as WorkerTermState).inputMode = "hijack";
    news();
    const taken = { owner: "the robot", lease_s: 60 };
    expect((await ask(server, "POST", "/worker/w1/hijack/acquire", taken, ADMIN)).status).toBe(200);
    expect(news()).toEqual([["hijack.acquired", "the robot", null, { hijack_type: "rest", lease_s: 60 }]]);
    expect((await ask(server, "POST", "/worker/w1/hijack/acquire", taken, ADMIN)).status).toBe(409);
    expect(news()).toEqual([]);

    vi.spyOn(performance, "now").mockReturnValue(performance.now() + 61_000);
    await hub.lease.cleanupExpired("w1");
    expect(news()).toEqual([["hijack.expired", null, null, { hijack_type: "rest" }]]);
    const admin = await joinBrowser(hub);
    await admin.say({ type: "hijack_request" });
    news();
    vi.spyOn(performance, "now").mockReturnValue(performance.now() + 61_000);
    await hub.lease.cleanupExpired("w1");
    expect(news()).toEqual([["hijack.expired", null, null, { hijack_type: "dashboard" }]]);
  });

  it.each([
    ["acquire", "acquire", "rest_acquire_rate_limit_per_sec"],
    ["send", "00000000-0000-4000-8000-000000000000/send", "rest_send_rate_limit_per_sec"],
    ["step", "00000000-0000-4000-8000-000000000000/step", "rest_send_rate_limit_per_sec"],
  ])("of a caller who asks too often to %s", async (verb, path, setting) => {
    const server = await watched({ [setting]: 1 });
    const statuses: number[] = [];
    while (!statuses.includes(429) && statuses.length < 50) {
      statuses.push((await ask(server, "POST", `/worker/w1/hijack/${path}`, { keys: "x" }, ADMIN)).status);
    }
    expect(server.news()).toEqual([
      ["rate_limit.triggered", null, null, { client_id: "unknown", limit_type: `rest_${verb}` }],
    ]);
  });

  it.each(DENIED)("of who was denied $path", async ({ event: expected, path, status }) => {
    const server = await watched();
    const method = path.endsWith("/snapshot") ? "GET" : "POST";
    const leased = path.replace("/h1/", "/00000000-0000-4000-8000-000000000000/");
    const mallory = bearer("mallory", ["viewer"]);
    expect((await ask(server, method, leased, method === "POST" ? {} : undefined, mallory)).status).toBe(status);
    expect(server.events).toEqual([{ ...expected, timestamp: expect.any(Number) }]);
  });

  it("nothing of an unknown session whose mode is to change but that", async () => {
    const server = await watched();
    expect((await ask(server, "POST", "/worker/nobody/input_mode", {}, ADMIN)).status).toBe(404);
    expect(server.news()).toEqual([["auth.denied", "root", null, { status: 404, reason: "unknown_session" }]]);
  });

  it("the last of it before it ends", async () => {
    const { app, telemetry } = await watched();
    const stop = await app.start();
    expect(telemetry.drain).not.toHaveBeenCalled();
    await stop();
    expect(telemetry.drain).toHaveBeenCalledTimes(1);
  });

  it("over the webhook that is configured", async () => {
    const governance = { telemetry_webhook_url: URL_, telemetry_webhook_secret: null };
    const auth = { ...JWT_AUTH, worker_bearer_token: WORKER_TOKEN };
    const { app, hub } = serve([], { governance, auth }, { outbound: OUTBOUND });
    const stop = await app.start();
    await (await joinWorker(hub)).leave();
    await stop();
    expect(told()).toEqual(["session.registered"]);
  });
});
