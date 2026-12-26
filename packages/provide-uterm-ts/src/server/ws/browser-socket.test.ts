//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a browser is told when it joins, may ask while it is there, and leaves behind. */

import { describe, expect, it, vi } from "vitest";
import { MAX_WAITING_CHARS } from "../../hub/index.ts";
import { loadSpec } from "../../testing/golden.ts";
import { type FakeSocket, joinBrowser, joinWorker, known, WORKER_TOKEN } from "../../testing/socket-harness.ts";
import { SessionHub, type SessionHubOptions } from "../session-hub.ts";

const NOW = 1_700_000_000;

/** A hub with a worker, and what it counted. */
async function build(options: SessionHubOptions = {}, inputMode = "hijack") {
  const metrics: string[] = [];
  const hub = new SessionHub({
    workerToken: WORKER_TOKEN,
    wallNow: () => NOW,
    onMetric: (name) => void metrics.push(name),
    ...options,
  });
  const worker = await joinWorker(hub);
  await worker.say({ type: "worker_hello", input_mode: inputMode, protocol_version: 1 });
  worker.news();
  const orders = () => worker.news().flatMap((frame) => (frame.type === "control" ? [frame.action] : [frame.type]));
  const events = () =>
    (hub.registry.get("w1")?.events.toArray() ?? []).filter(({ type }) => /hijack|input/.test(String(type)));
  return { hub, worker, orders, metrics, events };
}

async function done(...sockets: (FakeSocket | undefined)[]): Promise<void> {
  for (const socket of sockets) {
    await socket?.leave();
  }
}

describe("joining", () => {
  it("is answered with what the browser is, who holds the worker, and its screen", async () => {
    const { hub, worker, orders } = await build();
    const first = await joinBrowser(hub, { role: "operator" });
    expect(orders()).toEqual(["snapshot_req"]);
    await worker.say({ type: "snapshot", screen: "$ ", ts: 5 });
    const browser = await joinBrowser(hub);
    expect(orders()).toEqual([]);
    expect(browser.news()).toEqual([
      {
        type: "hello",
        worker_id: "w1",
        can_hijack: true,
        hijacked: false,
        hijacked_by_me: false,
        worker_online: true,
        input_mode: "hijack",
        role: "admin",
        hijack_control: "ws",
        hijack_step_supported: true,
        capabilities: { hijack_control: "ws", hijack_step_supported: true },
        resume_supported: true,
        resume_token: expect.any(String),
        protocol_version: 1,
        protocol: { selected: 1, server_min: 1, server_max: 1 },
        // What the shared contract says of this server.
        ...loadSpec<{ hello_defaults: { typescript: object } }>("behavior.json").hello_defaults.typescript,
      },
      {
        type: "hijack_state",
        hijacked: false,
        owner: null,
        lease_expires_at: null,
        input_mode: "hijack",
      },
      expect.objectContaining({ type: "snapshot", screen: "$ " }),
    ]);
    await done(browser, first, worker);
  });

  it("is possible before there is a worker", async () => {
    const hub = new SessionHub();
    const browser = await joinBrowser(hub, { role: "viewer" });
    expect(browser.of("hello")).toMatchObject([{ worker_online: false, can_hijack: false, role: "viewer" }]);
    await browser.leave();
    expect(hub.registry.get("w1")).toBeUndefined();
  });

  it("is refused past what one caller may hold, and counted by caller", async () => {
    const { hub, worker } = await build({ maxConnectionsPerPrincipal: 1 });
    const first = await joinBrowser(hub);
    const second = await joinBrowser(hub);
    expect(second.closed).toEqual({ code: 1008, reason: "too many connections" });
    const other = await joinBrowser(hub, { principal: known("bob", ["viewer"]), role: "viewer" });
    expect(other.closed).toBeUndefined();
    await done(first);
    const third = await joinBrowser(hub);
    expect(third.closed).toBeUndefined();
    await done(second, other, third, worker);
  });

  it("leaves nothing behind when it fails half way", async () => {
    const { hub, worker } = await build({ maxConnectionsPerPrincipal: 1 });
    const broken = await joinBrowser(hub, { broken: true });
    await expect(broken.leave()).rejects.toThrow("connection closed");
    expect(hub.registry.get("w1")?.browsers.size).toBe(0);
    vi.spyOn(hub.resume.store, "create").mockRejectedValueOnce(new Error("store is down"));
    await expect((await joinBrowser(hub)).leave()).rejects.toThrow("store is down");
    const next = await joinBrowser(hub);
    expect(next.of("hello")).toHaveLength(1);
    await done(next, worker);
  });

  it("ends at once for somebody whose access was taken back meanwhile", async () => {
    const { hub, worker } = await build();
    const browser = await joinBrowser(hub, { dismissed: () => ({ code: 4410, reason: "gone" }) });
    expect(browser.closed).toEqual({ code: 4410, reason: "gone" });
    expect(browser.received).toEqual([]);
    await done(browser, worker);
  });
});

describe("what is broadcast while a browser is being greeted", () => {
  /** A browser that joins, and what is broadcast in the middle of its greeting. */
  async function meanwhile(broadcast: (hub: SessionHub) => Promise<void>, options: SessionHubOptions = {}) {
    const built = await build(options);
    await built.worker.say({ type: "snapshot", screen: "$ ", ts: 7 });
    built.hub.browserJoinHooks.push(async () => broadcast(built.hub));
    return { ...built, browser: await joinBrowser(built.hub, { role: "viewer" }) };
  }

  it("is told after the greeting, in order", async () => {
    const { browser, worker } = await meanwhile(async (hub) => {
      await hub.tell("w1", { type: "term", data: "one" });
      await hub.tell("w1", { type: "http_req", _channel: "http" });
    });
    expect(browser.received.map(({ type }) => type)).toEqual(["hello", "hijack_state", "snapshot", "data", "http_req"]);
    await done(browser, worker);
  });

  it("ends the connection when it is too much", async () => {
    const { hub, browser, worker } = await meanwhile((sent) =>
      sent.tell("w1", { type: "http_req", _channel: "http", body: "x".repeat(MAX_WAITING_CHARS) }),
    );
    expect(browser.closed).toEqual({ code: 1013, reason: "reading too slowly" });
    expect(browser.of("http_req")).toEqual([]);
    expect(hub.registry.get("w1")?.browsers.size).toBe(0);
    await done(browser, worker);
  });

  it("is made up for by a screen when it is more output than waits for anybody", async () => {
    const { browser, worker, orders } = await meanwhile(async (hub) => {
      for (const data of ["x".repeat(MAX_WAITING_CHARS), "y", "end"]) {
        await hub.tell("w1", { type: "term", data });
      }
    });
    expect(browser.received.map(({ type }) => type)).toEqual(["hello", "hijack_state", "snapshot", "snapshot"]);
    expect(orders().at(-1)).toBe("snapshot_req");
    await done(browser, worker);
  });

  it("is not told as it stands when the policy cannot be asked", async () => {
    let isDown = false;
    const { browser } = await meanwhile(
      async (hub) => {
        isDown = true;
        await hub.tell("w1", { type: "term", data: "one" });
      },
      {
        outputPolicy: async () => {
          if (isDown) {
            throw new Error("no answer");
          }
          return [];
        },
      },
    );
    await expect(browser.leave()).rejects.toThrow("no answer");
    expect(browser.received.map(({ type }) => type)).toEqual(["hello", "hijack_state", "snapshot"]);
  });
});

describe("a browser that is there", () => {
  it("goes when its stream cannot be read", async () => {
    const { hub, worker } = await build();
    const browser = await joinBrowser(hub);
    await browser.type("\x10x");
    expect(browser.closed).toEqual({ code: 1003, reason: "invalid control prefix" });
    await done(browser, worker);
  });

  it("may type and ask only so much a second", async () => {
    const { hub, worker, metrics, orders } = await build({ browserRate: 2, now: () => 1 }, "open");
    const browser = await joinBrowser(hub, { role: "operator" });
    browser.news();
    orders();
    for (const key of ["a", "b", "c"]) {
      await browser.type(key);
    }
    expect(browser.news()).toMatchObject([{ type: "error", message: "rate_limited" }]);
    expect(metrics).toContain("ws_browser_rate_limited_total");
    expect(orders()).toEqual(["data", "data"]);
    for (let asked = 0; asked < 11; asked += 1) {
      await browser.say({ type: "ping" });
    }
    const answers = browser.news();
    expect(answers.filter(({ type }) => type === "pong")).toHaveLength(10);
    expect(answers.at(-1)).toMatchObject({ type: "error", message: "rate_limited" });
    expect(metrics).toContain("ws_browser_control_rate_limited_total");
    await done(browser, worker);
  });

  it("has its messages offered to whatever else handles them", async () => {
    const { hub, worker } = await build();
    const browser = await joinBrowser(hub);
    const asked: unknown[] = [];
    hub.browserMessageHooks.push(async (session, message) => {
      asked.push([session.workerId, message.type]);
      return message.type === "ping";
    });
    browser.news();
    await browser.say({ type: "ping" });
    await browser.say({ type: "unheard_of" });
    expect(browser.news()).toEqual([]);
    expect(asked).toEqual([
      ["w1", "ping"],
      ["w1", "unheard_of"],
    ]);
    await done(browser, worker);
  });

  it.each([
    ["session admin", known("eve", ["admin"], "w1"), { group_id: "g", data: "x" }, "global admin role required"],
    ["admin", known("alice", ["admin"]), { group_id: 7, data: "x" }, "group_id must be a string"],
    ["admin", known("alice", ["admin"]), { group_id: "g", data: ["x"] }, "data must be a string"],
    ["admin", known("alice", ["admin"]), { group_id: null, data: 1 }, "group_id must be a string"],
  ])("cannot send to a group with this: %s %#", async (_who, principal, fields, message) => {
    const { hub, worker } = await build();
    const sent = vi.fn(async () => true);
    hub.browserMessageHooks.push(sent);
    const browser = await joinBrowser(hub, { principal });
    browser.news();
    await browser.say({ type: "fanout_send", ...fields });
    expect(browser.news()).toMatchObject([{ type: "error", message }]);
    expect(sent).not.toHaveBeenCalled();
    await browser.say({ type: "fanout_send" });
    expect(sent).toHaveBeenCalledTimes(message.startsWith("global") ? 0 : 1);
    await done(browser, worker);
  });
});

describe("taking a worker over", () => {
  it("pauses it, tells everybody, and gives it back", async () => {
    const { hub, worker, orders, metrics, events } = await build();
    const browser = await joinBrowser(hub);
    const watching = await joinBrowser(hub, { role: "viewer" });
    orders();
    browser.news();
    watching.news();
    await browser.say({ type: "hijack_request" });
    expect(orders()).toEqual(["pause"]);
    expect(browser.news()).toMatchObject([{ type: "hijack_state", hijacked: true, owner: "me" }]);
    expect(watching.news()).toMatchObject([{ type: "hijack_state", hijacked: true, owner: "other" }]);
    await browser.say({ type: "hijack_step" });
    expect(orders()).toEqual(["step"]);
    await browser.say({ type: "heartbeat" });
    expect(browser.news()).toMatchObject([
      { type: "heartbeat_ack", lease_expires_at: expect.any(Number) },
      { type: "hijack_state", owner: "me" },
    ]);
    await browser.say({ type: "analyze_req" });
    await browser.say({ type: "snapshot_req" });
    await watching.say({ type: "snapshot_req" });
    await watching.say({ type: "analyze_req" });
    await watching.say({ type: "heartbeat" });
    await watching.say({ type: "hijack_step" });
    await watching.say({ type: "hijack_release" });
    expect(orders()).toEqual(["analyze_req", "snapshot_req"]);
    await browser.say({ type: "hijack_release" });
    expect(orders()).toEqual(["resume"]);
    await watching.say({ type: "snapshot_req" });
    expect(orders()).toEqual(["snapshot_req"]);
    expect(events()).toMatchObject([
      { type: "hijack_acquired", data: { owner: "dashboard_ws" } },
      { type: "hijack_step", data: { owner: "dashboard_ws" } },
      { type: "hijack_released", data: { owner: "dashboard_ws" } },
    ]);
    expect(metrics).toEqual(
      expect.arrayContaining(["hijack_acquires_total", "hijack_steps_total", "hijack_releases_total"]),
    );
    await done(browser, watching, worker);
  });

  it("is for an admin", async () => {
    const { hub, worker } = await build();
    const browser = await joinBrowser(hub, { role: "operator" });
    browser.news();
    await browser.say({ type: "hijack_request" });
    expect(browser.news()).toMatchObject([{ message: "Hijack requires admin role." }]);
    await done(browser, worker);
  });

  it("is not for a session anybody types in", async () => {
    const { hub, worker } = await build({}, "open");
    const browser = await joinBrowser(hub);
    browser.news();
    await browser.say({ type: "hijack_request" });
    expect(browser.news()).toMatchObject([{ message: "Hijack not available in open input mode." }]);
    await done(browser, worker);
  });

  it("needs a worker, then and at every step", async () => {
    const { hub, worker, orders } = await build();
    const browser = await joinBrowser(hub);
    browser.news();
    vi.spyOn(hub.lease, "tryAcquireWs").mockResolvedValueOnce({ ok: false, reason: "no_worker" });
    orders();
    await browser.say({ type: "hijack_request" });
    // The worker was told to pause, for nothing.
    expect(orders()).toEqual(["pause", "resume"]);
    await browser.say({ type: "hijack_request" });
    browser.news();
    worker.broken = true;
    await browser.say({ type: "hijack_step" });
    expect(browser.news()).toMatchObject([{ message: "No worker connected for this session." }]);
    await browser.say({ type: "hijack_request" });
    expect(browser.news()).toMatchObject([
      { message: "No worker connected for this session." },
      { type: "hijack_state" },
    ]);
    await done(browser, worker);
  });

  it("does not take it from another", async () => {
    const { hub, worker, orders, metrics } = await build();
    const holder = await joinBrowser(hub);
    const other = await joinBrowser(hub, { principal: known("bob", ["admin"]) });
    await holder.say({ type: "hijack_request" });
    orders();
    other.news();
    await other.say({ type: "hijack_request" });
    expect(other.news()).toMatchObject([
      { message: "Already hijacked by another client." },
      { type: "hijack_state", hijacked: true, owner: "other" },
    ]);
    expect(orders()).toEqual(["pause"]);
    expect(metrics).toContain("hijack_conflicts_total");
    await done(other, holder, worker);
  });

  it("ends when its browser leaves", async () => {
    const { hub, worker, orders, events } = await build();
    const browser = await joinBrowser(hub);
    await browser.say({ type: "hijack_request" });
    orders();
    await browser.leave();
    expect(orders()).toEqual(["resume"]);
    expect(events().at(-1)).toMatchObject({
      type: "hijack_released",
      data: { owner: "dashboard_ws_disconnect" },
    });
    await worker.leave();
  });

  it("does not let the worker run under a lease that was taken since", async () => {
    const { hub, worker, orders } = await build();
    const browser = await joinBrowser(hub);
    await browser.say({ type: "hijack_request" });
    orders();
    vi.spyOn(hub.lease, "stillHijacked").mockResolvedValue(true);
    await browser.leave();
    expect(orders()).toEqual([]);
    await worker.leave();
  });

  it("lets a worker run that was paused for a browser whose lease ran out", async () => {
    let clock = 1000;
    const { hub, worker, orders } = await build({ now: () => clock });
    const browser = await joinBrowser(hub);
    await browser.say({ type: "hijack_request" });
    orders();
    clock += 46;
    vi.spyOn(hub.connections, "cleanupBrowserDisconnect").mockReturnValueOnce({
      wasOwner: false,
      restStillActive: false,
      resumeWithoutOwner: true,
    });
    await browser.leave();
    expect(orders()).toEqual(["resume"]);
    await worker.leave();
  });

  it.each(["http_action", "http_intercept_toggle", "http_inspect_toggle"])(
    "is what an order for the inspector needs: %s",
    async (type) => {
      const { hub, worker, orders } = await build();
      const browser = await joinBrowser(hub);
      orders();
      await browser.say({ type, id: "r" });
      expect(orders()).toEqual([]);
      await browser.say({ type: "hijack_request" });
      await browser.say({ type, id: "r" });
      expect(orders()).toEqual(["pause", type]);
      await done(browser, worker);
    },
  );

  it("tells whoever has to know that the last browser is gone", async () => {
    const onBrowsersGone = vi.fn();
    const { hub, worker } = await build({ onBrowsersGone });
    const [first, second] = [await joinBrowser(hub), await joinBrowser(hub)];
    await first.leave();
    expect(onBrowsersGone).not.toHaveBeenCalled();
    await second.leave();
    expect(onBrowsersGone).toHaveBeenCalledExactlyOnceWith("w1");
    await worker.leave();
  });
});

describe("a browser that reads slowly", () => {
  /** A slow browser and a quick one of the same session, and what makes the slow one read. */
  async function two(options: SessionHubOptions = {}) {
    const built = await build(options);
    const [slow, quick] = [await joinBrowser(built.hub), await joinBrowser(built.hub, { role: "viewer" })];
    let read = () => {};
    slow.unread = new Promise((resolve) => {
      read = resolve;
    });
    slow.news();
    quick.news();
    built.orders();
    return { ...built, slow, quick, read };
  }
  const output = (socket: FakeSocket) => socket.news().filter(({ type }) => type !== "presence_update");

  it("holds up nobody, and gets all of it in the end", async () => {
    const { hub, worker, slow, quick, read } = await two();
    for (const text of ["one", "two", "three"]) {
      await worker.type(text);
    }
    const all = ["one", "two", "three"].map((data) => expect.objectContaining({ data }));
    await vi.waitFor(() => expect(quick.received).toEqual(all));
    expect(output(slow)).toEqual([]);
    read();
    await vi.waitFor(() => expect(slow.received).toEqual(all));
    expect(hub.browserPaces.size).toBe(1);
    await done(slow);
    expect(hub.browserPaces.size).toBe(1);
    await done(quick, worker);
    expect(hub.browserPaces.size).toBe(0);
  });

  it("is sent the last screen, as it may see it, for what it missed", async () => {
    const { hub, worker, orders, slow, quick, read } = await two();
    const [reader] = hub.registry.get("w1")?.browsers.keys() ?? [];
    const shown = vi.spyOn(hub, "getLastSnapshot");
    await worker.say({ type: "snapshot", screen: "$ late", ts: 7 });
    for (let sent = 0; sent <= MAX_WAITING_CHARS; sent += 2 ** 18) {
      await worker.type("x".repeat(2 ** 18));
    }
    await worker.type("end");
    await vi.waitFor(() => expect(quick.received.at(-1)).toMatchObject({ data: "end" }));
    orders();
    read();
    // What was on its way when it stopped reading comes first.
    await vi.waitFor(() => expect(output(slow).at(-1)).toMatchObject({ type: "snapshot", screen: "$ late" }));
    expect(shown).toHaveBeenCalledWith("w1", reader);
    expect(orders()).toEqual(["snapshot_req"]);
    await worker.type("more");
    await vi.waitFor(() => expect(output(slow)).toMatchObject([{ data: "more" }]));
    await done(slow, quick, worker);
  });

  it("has a screen asked for when there was none yet", async () => {
    const { worker, orders, slow, quick, read } = await two();
    for (let sent = 0; sent <= MAX_WAITING_CHARS; sent += 2 ** 18) {
      await worker.type("x".repeat(2 ** 18));
    }
    await worker.type("end");
    await vi.waitFor(() => expect(quick.received.at(-1)).toMatchObject({ data: "end" }));
    orders();
    read();
    await vi.waitFor(() => expect(orders()).toEqual(["snapshot_req"]));
    expect(slow.of("snapshot")).toEqual([]);
    await done(slow, quick, worker);
  });
});
