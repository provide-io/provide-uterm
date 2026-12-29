//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SCREEN_QUESTION_LOST_S } from "../bridge/contracts.ts";
import { encodeControlFrame } from "../control-channel/index.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, hijacked, hosted, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";
import { sdkLogs } from "../testing/sdk-logs.ts";
import { BROWSER_FRAMES_PER_S, BROWSER_IDLE_S, configFromEnv, Session } from "./index.ts";

const START = 1_800_000_000;

beforeEach(async () => {
  await stubWorkerd();
  // Not `setImmediate`, for waiting until a signature has been checked.
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance", "setTimeout", "clearTimeout"] });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const later = (seconds: number): void => void vi.advanceTimersByTime(seconds * 1000);
const error = (message: string) => ({ type: "error", message });
const typed = (data: string) => ({ type: "term", data });

describe("a browser that arrives", () => {
  it("is told what it may do, where the hijack stands and what is on the screen", async () => {
    const { app, worker } = await hosted();
    const snapshot = { type: "snapshot", screen: "$ ", ts: 7 };
    await app.say(worker, snapshot);
    const browser = await app.browser("operator");
    const [hello, ...rest] = browser.take();
    expect(hello).toMatchObject({
      type: "hello",
      worker_id: "s1",
      worker_online: true,
      can_hijack: false,
      input_mode: "hijack",
      role: "operator",
      hijack_control: "ws",
      resume_supported: true,
      presence_enabled: false,
      ts: START,
    });
    expect(hello?.resume_token).toMatch(/^[\w-]{43}\.[\w-]{43}$/);
    expect(app.ctx.db.prepare("SELECT token, role FROM resume_tokens").all()).toEqual([
      { token: hello?.resume_token, role: "operator" },
    ]);
    expect(rest).toEqual([
      { type: "hijack_state", hijacked: false, owner: null, lease_expires_at: null, input_mode: "hijack", ts: START },
      snapshot,
    ]);
  });

  it("is given nothing to come back with where that is switched off", async () => {
    const { app } = await hosted({ RESUME_ENABLED: "0" });
    const browser = await app.browser();
    expect(browser.take()[0]).toMatchObject({ type: "hello", resume_supported: false });
    expect(app.ctx.rows("resume_tokens")).toBe(0);
    await app.say(browser, { type: "resume", token: "anything" });
    expect(browser.take()).toEqual([]);
    // Its lease is in the name of its socket then.
    await app.say(browser, { type: "hijack_request" });
    expect(browser.take()).toMatchObject([{ type: "hijack_state", owner: "me" }]);
    await app.hangUp(browser);
    expect(app.ctx.db.prepare("SELECT hijack_id FROM session_state").get()).toEqual({ hijack_id: null });
  });

  it("keeps a valid token unused if resume was switched off before reconnect", async () => {
    const { app } = await hosted();
    const first = await app.browser();
    const token = String(first.take()[0]?.resume_token);
    await app.hangUp(first);
    Object.assign(app.env, { RESUME_ENABLED: "0" });
    app.evict();
    const after = await app.browser();
    expect(after.take()[0]).toMatchObject({ resume_supported: false });
    await app.say(after, { type: "resume", token });
    expect(after.take()).toEqual([]);
    expect(app.store.getResumeToken(token)).toBeDefined();
  });

  it("clears away the tokens nobody came back with", async () => {
    const { app } = await hosted();
    await app.browser();
    later(301);
    await app.browser();
    expect(app.ctx.rows("resume_tokens")).toBe(1);
  });
});

describe("what a worker says", () => {
  it("is passed on as it came, and logged", async () => {
    const { app, worker } = await hosted();
    const browser = await app.browser("viewer");
    browser.take();
    await app.say(worker, `one${encodeControlFrame({ type: "analysis", formatted: "a prompt", ts: 3 })}two`);
    expect(browser.take()).toEqual([typed("one"), { type: "analysis", formatted: "a prompt", ts: 3 }, typed("two")]);
    expect(app.ctx.db.prepare("SELECT event_type FROM session_events ORDER BY seq").all()).toEqual(
      ["worker_connected", "term", "analysis", "term"].map((event_type) => ({ event_type })),
    );
  });

  it("is answered when it is not a frame", async () => {
    const { app, worker } = await hosted();
    const browser = await app.browser();
    browser.take();
    await app.say(worker, "\u0010\u0002nonsense");
    expect(worker.take()).toMatchObject([{ type: "error" }]);
    await app.say(browser, "\u0010\u0002nonsense");
    expect(browser.take()).toMatchObject([{ type: "error" }]);
    expect(worker.take()).toEqual([]);
    // One that cannot be told any more has gone.
    worker.broken = true;
    await app.say(worker, "\u0010\u0002nonsense");
    expect(worker.closed).toEqual([{ code: 1011, reason: "worker send failed" }]);
  });

  it("sets the mode of the session, unless somebody drives", async () => {
    const { app, worker } = await hosted();
    const mode = () => app.ctx.db.prepare("SELECT input_mode FROM session_state").get()?.input_mode;
    await app.say(worker, { type: "worker_hello", input_mode: "open" });
    expect(mode()).toBe("open");
    // One that says nothing of it changes nothing.
    await app.say(worker, { type: "worker_hello" });
    expect(mode()).toBe("open");
    await app.say(worker, { type: "worker_hello", input_mode: "hijack" });
    expect(mode()).toBe("hijack");
    const admin = await app.browser();
    await app.say(admin, { type: "hijack_request" });
    await app.say(worker, { type: "worker_hello", input_mode: "open" });
    expect(mode()).toBe("hijack");
  });

  it.each([
    [{}, undefined],
    [{ protocol_version: 0 }, undefined],
    [{ protocol_version: 1 }, undefined],
    [{ protocol: {} }, undefined],
    [{ protocol: { preferred: 1 } }, undefined],
    [{ protocol: { min: 1, max: 99 } }, undefined],
    [{ protocol_version: 99 }, [99, 99]],
    [{ protocol: { min: 98, max: 99 } }, [98, 99]],
  ])("has to be in a protocol that is spoken here: %j", async (said, refused) => {
    const { app, worker } = await hosted();
    const browser = await app.browser();
    browser.take();
    const hello = encodeControlFrame({ type: "worker_hello", input_mode: "open", ...said });
    await app.say(worker, `${hello}after`);
    if (refused === undefined) {
      expect(worker.closed).toEqual([]);
      expect(browser.take().map(({ type }) => type)).toEqual(["worker_hello", "term"]);
      return;
    }
    expect(worker.closed).toEqual([{ code: 1002, reason: "protocol_mismatch" }]);
    expect(browser.take()).toEqual([
      {
        type: "error",
        reason: "protocol_mismatch",
        client_min: refused[0],
        client_max: refused[1],
        server_min: 1,
        server_max: expect.any(Number),
      },
    ]);
  });

  it("is not passed on when it is more than may be buffered", async () => {
    const warn = sdkLogs();
    const { app, worker } = await hosted({ MAX_BUFFER_BYTES: "1024" });
    const browser = await app.browser();
    browser.take();
    await app.say(worker, "x".repeat(1024));
    await app.say(worker, "x".repeat(1025));
    expect(browser.take()).toHaveLength(1);
    expect(warn).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_frame_oversized", bytes: 1025 },
    ]);
  });

  it("does not wait for a browser that is gone", async () => {
    const { app, worker, admin } = await hijacked();
    const viewer = await app.browser("viewer");
    viewer.take();
    admin.broken = true;
    await app.say(worker, "x");
    expect(viewer.take()).toMatchObject([typed("x"), { type: "hijack_state", hijacked: false }]);
    expect(worker.take()).toMatchObject([{ type: "control", action: "resume", owner: "browser_disconnected" }]);
  });
});

describe("typing", () => {
  it("is for whoever drives", async () => {
    const { app, worker, admin } = await hijacked();
    const other = await app.browser("admin", "admin-2");
    other.take();
    await app.say(admin, "ls\r");
    expect(worker.take()).toEqual([typed("ls\r")]);
    await app.say(admin, { type: "input", data: "pwd\r" });
    expect(worker.take()).toEqual([typed("pwd\r")]);
    await app.say(other, "rm\r");
    expect(other.take()).toEqual([error("not_owner")]);
    await app.say(admin, { type: "hijack_release" });
    worker.take();
    admin.take();
    await app.say(admin, "ls\r");
    expect(admin.take()).toEqual([error("not_hijacked")]);
    expect(worker.take()).toEqual([]);
  });

  it("is over with the lease, before the alarm has gone off", async () => {
    const { app, worker, admin } = await hijacked();
    later(60);
    await app.say(admin, "ls\r");
    expect(admin.take()).toEqual([error("not_hijacked")]);
    expect(worker.take()).toEqual([]);
  });

  it("is for everybody but viewers in an open session", async () => {
    const { app, worker } = await hosted();
    await app.say(worker, { type: "worker_hello", input_mode: "open" });
    const operator = await app.browser("operator");
    const viewer = await app.browser("viewer");
    operator.take();
    viewer.take();
    await app.say(operator, "ls\r");
    expect(worker.take()).toEqual([typed("ls\r")]);
    await app.say(viewer, "rm\r");
    expect(viewer.take()).toEqual([error("viewer_cannot_send")]);
    expect(worker.take()).toEqual([]);
  });

  it("is refused past so many frames in a second", async () => {
    const { app, worker, admin } = await hijacked();
    await app.say(admin, "x");
    const frames = encodeControlFrame({ type: "input", data: "x" }).repeat(BROWSER_FRAMES_PER_S);
    await app.say(admin, frames);
    expect(admin.take()).toEqual([error("rate_limited")]);
    expect(
      worker
        .take()
        .map(({ data }) => data)
        .join(""),
    ).toHaveLength(BROWSER_FRAMES_PER_S);
    // What it says besides is counted for itself, and begins with the hijack.
    await app.say(admin, encodeControlFrame({ type: "ping" }).repeat(BROWSER_FRAMES_PER_S - 1));
    expect(admin.takeTypes()).toEqual(Array(BROWSER_FRAMES_PER_S - 1).fill("heartbeat"));
    await app.say(admin, { type: "ping" });
    expect(admin.take()).toEqual([error("rate_limited")]);
    later(1);
    await app.say(admin, "x");
    expect(admin.take()).toEqual([]);
  });
});

describe("doing one thing after the other", () => {
  it("goes on after one that failed", async () => {
    const { ctx, env } = new Deployment();
    const session = new Session(ctx, env, configFromEnv(env));
    const order: string[] = [];
    const failed = session.exclusive(async () => {
      await Promise.resolve();
      order.push("first");
      throw new Error("no");
    });
    const next = session.exclusive(async () => order.push("second"));
    await expect(failed).rejects.toThrow("no");
    await next;
    expect(order).toEqual(["first", "second"]);
  });
});

describe("who else is there", () => {
  async function together() {
    const app = new Deployment();
    app.register({ visibility: "public", presence: true });
    const worker = await app.worker();
    const first = await app.browser("admin");
    const second = await app.browser("viewer");
    return { app, worker, first, second };
  }

  it("is told on arriving, and when somebody leaves", async () => {
    const { app, first, second } = await together();
    const [hello, sync] = second.take();
    expect(hello).toMatchObject({ presence_enabled: true });
    expect(sync).toMatchObject({
      type: "presence_sync",
      users: [{ user_id: expect.any(String) }],
      config: { auto_transfer_idle_s: expect.any(Number), keystroke_queue: "display" },
    });
    const [{ user_id: id } = {}] = (sync?.users ?? []) as Array<{ user_id?: string }>;
    await app.hangUp(first);
    expect(second.take()).toEqual([{ type: "presence_leave", user_id: id, ts: START }]);
  });

  it("keeps presence off for invalid registry settings", async () => {
    const app = new Deployment();
    app.register({ visibility: "public", presence: true, keystroke_queue: "bogus" });
    expect((await app.browser()).takeTypes()).not.toContain("presence_sync");
  });

  it("uses private queue settings from the session and forgets on eviction", async () => {
    const app = new Deployment();
    const config = { auto_transfer_idle_s: 13, keystroke_queue: "replay", keystroke_replay_confirm: false };
    app.register({ visibility: "public", presence: true, ...config });
    const first = await app.browser();
    const second = await app.browser("admin", "other");
    expect(second.take()[1]).toMatchObject({ config, your_id: expect.any(String) });
    first.take();
    await app.say(first, { type: "control_request" });
    await app.say(second, { type: "queued_input", keys: "ls\r" });
    expect(second.take().at(-1)).toMatchObject({ type: "presence_update", queued_keys: "ls↵" });
    later(3);
    expect(first.take().at(-1)).toMatchObject({ type: "auto_transfer_warning", seconds_remaining: 10 });
    later(10);
    expect(first.take().at(-1)).toMatchObject({ type: "control_transfer", queued_keys: "" });
    expect(second.take().at(-1)).toMatchObject({ type: "control_transfer", queued_keys: "ls\r" });
    const [stale] = app.evict() as [FakeSocket, FakeSocket];
    await app.say(stale, { type: "queued_input", keys: "discard" });
    expect(stale.take().at(-1)).toMatchObject({ type: "presence_sync" });
    expect((await app.browser()).take()[1]?.owner_id).toBeUndefined();
  });

  it("resets the idle warning when the owner types directly", async () => {
    const app = new Deployment();
    app.register({ visibility: "public", presence: true, auto_transfer_idle_s: 13 });
    const first = await app.browser();
    const next = await app.browser("admin", "next");
    await app.say(first, { type: "control_request" });
    await app.say(next, { type: "queued_input", keys: "x" });
    later(2);
    await app.say(first, { type: "input", data: "x" });
    first.take();
    later(1);
    expect(first.takeTypes()).toEqual([]);
    later(2);
    expect(first.takeTypes()).toEqual(["auto_transfer_warning"]);
    await app.hangUp(next);
  });

  it.each([true, false])("resets the owner's idle timer only for active typing: %s", async (typing) => {
    const app = new Deployment();
    app.register({ visibility: "public", presence: true, auto_transfer_idle_s: 13 });
    const first = await app.browser();
    const next = await app.browser("admin", "next");
    await app.say(first, { type: "control_request" });
    await app.say(next, { type: "queued_input", keys: "x" });
    first.take();
    later(2);
    await app.say(first, { type: "presence_update", typing });
    later(1);
    expect(first.takeTypes()).toEqual(typing ? [] : ["auto_transfer_warning"]);
    later(2);
    expect(first.takeTypes()).toEqual(typing ? ["auto_transfer_warning"] : []);
    await app.hangUp(next);
  });

  it("honors a disabled timeout and keeps the preview private until a manual turn", async () => {
    const app = new Deployment("s1", { DECKMUX_AUTO_TRANSFER_IDLE_S: "0" });
    app.register({ visibility: "public", presence: true });
    const first = await app.browser();
    await app.say(first, { type: "control_request" });
    const next = await app.browser("admin", "next");
    expect(next.take()[1]?.owner_id).toBeTruthy();
    first.take();
    await app.say(next, { type: "control_request" });
    await app.say(next, { type: "queued_input", keys: "x\r" });
    await app.say(first, { type: "presence_update", typing: false, keys: "bad", queued_keys: "bad" });
    expect(next.take().at(-1)).not.toHaveProperty("keys");
    later(60);
    expect(first.take()).toEqual([]);
    await app.say(first, { type: "control_request" });
    await app.say(next, { type: "control_request" });
    expect(next.take().at(-1)?.queued_keys).toBe("x↵");
    expect(first.take().at(-1)?.queued_keys).toBe("");
    await app.hangUp(next);
  });

  it.each(["gone", "ownerGone", "lostRole", "long"])(
    "checks the current participants again at idle: %s",
    async (why) => {
      const app = new Deployment();
      app.register({ visibility: "public", presence: true, auto_transfer_idle_s: why === "long" ? 200000 : 30 });
      const worker = await app.worker();
      await app.say(worker, { type: "worker_hello", input_mode: "open" });
      const first = await app.browser();
      const next = await app.browser("operator", "other");
      await app.say(first, { type: "control_request" });
      await app.say(first, { type: "queued_input", keys: "no" });
      await app.say(next, { type: "queued_input", keys: "" });
      await app.say(next, { type: "control_request" });
      later(2);
      await app.say(first, { type: "presence_update", typing: true });
      if (why === "gone") next.readyState = 2;
      if (why === "ownerGone") first.readyState = 2;
      if (why === "lostRole") await app.say(worker, { type: "worker_hello", input_mode: "hijack" });
      first.take();
      later(why === "long" ? 86400 : 35);
      expect(first.takeTypes()).not.toContain("auto_transfer_warning");
      await app.hangUp(worker);
    },
  );

  it("does not relay a control request when a REST client holds the lease", async () => {
    const { app, second } = await together();
    const token = await tokenFor("admin-1", ["admin"]);
    const acquired = await app.ask("/worker/s1/hijack/acquire", { method: "POST", token, body: {} });
    expect(acquired.status).toBe(200);
    const sent = vi.spyOn(Session.prototype, "send");
    try {
      await app.say(second, { type: "control_request" });
      expect(sent).not.toHaveBeenCalled();
    } finally {
      sent.mockRestore();
    }
  });

  it("is passed among the browsers", async () => {
    const { app, worker, first, second } = await together();
    first.take();
    second.take();
    await app.say(first, { type: "presence_update", typing: true });
    expect(second.take()).toMatchObject([{ type: "presence_update", typing: true }]);
    await app.say(second, { type: "queued_input", keys: "ls" });
    expect(first.take()).toEqual([]);
    expect(second.take()).toEqual([]);

    await app.say(second, { type: "control_request" });
    expect(first.take()).toEqual([]);
    await app.say(first, { type: "hijack_request" });
    first.take();
    await app.say(second, { type: "queued_input", keys: "private" });
    expect(first.take()).toEqual([]);
    await app.say(first, { type: "control_request" });
    expect(first.take()).toEqual([]);
    await app.say(second, { type: "control_request" });
    expect(first.take()).toMatchObject([{ type: "control_request" }]);
    worker.take();
  });

  it("is known after a sleep to whoever says something first, and by who leaves", async () => {
    const { app, second: before } = await together();
    before.take();
    let [, first, second] = app.evict() as [FakeSocket, FakeSocket, FakeSocket];
    await app.say(first, { type: "presence_update", typing: true });
    expect(second.take()).toMatchObject([{ type: "presence_update", typing: true }]);
    [, first, second] = app.evict() as [FakeSocket, FakeSocket, FakeSocket];
    await app.hangUp(first);
    expect(second.take()).toMatchObject([{ type: "presence_leave" }]);
  });

  it("is nobody's business where that is switched off", async () => {
    const { app, admin } = await hijacked();
    const second = await app.browser("viewer");
    admin.take();
    for (const type of ["presence_update", "queued_input", "control_request"]) {
      await app.say(second, { type });
    }
    expect(admin.take()).toEqual([]);
  });
});

describe("what else a browser says", () => {
  it.each(["http_action", "http_intercept_toggle", "http_inspect_toggle"])(
    "passes %s on for whoever may type just now",
    async (type) => {
      const { app, worker } = await hosted();
      const operator = await app.browser("operator");
      const viewer = await app.browser("viewer");
      const admin = await app.browser();
      const answer = { type, id: "r1", action: "forward" };
      const refusals = async (socket: FakeSocket): Promise<unknown[]> => {
        socket.take();
        await app.say(socket, answer);
        return socket.take();
      };
      expect(await refusals(admin)).toEqual([error("not_hijacked")]);
      await app.say(admin, { type: "hijack_request" });
      worker.take();
      expect(await refusals(operator)).toEqual([error("not_owner")]);
      expect(worker.take()).toEqual([]);
      expect(await refusals(admin)).toEqual([]);
      expect(worker.take()).toMatchObject([answer]);

      await app.say(admin, { type: "hijack_release" });
      await app.say(worker, { type: "worker_hello", input_mode: "open" });
      worker.take();
      expect(await refusals(viewer)).toEqual([error("viewer_cannot_send")]);
      expect(worker.take()).toEqual([]);
      expect(await refusals(operator)).toEqual([]);
      expect(worker.take()).toMatchObject([answer]);
    },
  );

  it("asks for the screen, unless it would answer whoever drives", async () => {
    const { app, worker } = await hosted();
    const viewer = await app.browser("viewer");
    const admin = await app.browser();
    await app.say(viewer, { type: "snapshot_req" });
    expect(worker.take()).toEqual([{ type: "snapshot_req", req_id: expect.any(String), ts: START }]);
    await app.say(admin, { type: "hijack_request" });
    worker.take();
    await app.say(viewer, { type: "snapshot_req" });
    expect(worker.take()).toEqual([]);
    await app.say(admin, { type: "snapshot_req" });
    expect(worker.take()).toMatchObject([{ type: "snapshot_req" }]);
  });

  it("is answered to a ping with which runtime this is", async () => {
    const { app } = await hosted();
    const browser = await app.browser();
    browser.take();
    await app.say(browser, { type: "ping" });
    expect(browser.take()).toEqual([
      { type: "heartbeat", runtime_incarnation: expect.any(String), runtime_activation_seq: 1, ts: START },
    ]);
  });

  it("asks what the worker makes of the screen, for whoever drives", async () => {
    const { app, worker, admin } = await hijacked();
    const other = await app.browser("admin", "admin-2");
    other.take();
    await app.say(other, { type: "analyze_req" });
    expect([worker.take(), other.take()]).toEqual([[], []]);
    await app.say(admin, { type: "analyze_req" });
    expect(worker.take()).toEqual([{ type: "analyze_req", req_id: expect.any(String), ts: START }]);
  });

  it("is refused when nobody here knows it", async () => {
    const { app, worker } = await hosted();
    const browser = await app.browser();
    browser.take();
    await app.say(browser, { type: "analyze" });
    expect(browser.take()).toEqual([error("unsupported frame type: analyze")]);
    expect(worker.take()).toEqual([]);
  });
});

describe("a browser that does not keep up", () => {
  /** With 2 KiB on their way at most, and somebody 2 KiB behind. */
  async function behind(screen = true, settings: Record<string, string> = {}) {
    const { app, worker } = await hosted({
      BACKPRESSURE_HIGH_WATER_BYTES: "2048",
      BACKPRESSURE_LOW_WATER_BYTES: "1024",
      BACKPRESSURE_ACK_GRACE_S: "30",
      ...settings,
    });
    if (screen) {
      await app.say(worker, { type: "snapshot", screen: "$ ", cols: 80, ts: 1 });
    }
    const slow = await app.browser("viewer");
    await app.say(slow, { type: "ack", bytes: 0 });
    await app.say(worker, "x".repeat(2048));
    slow.take();
    return { app, worker, slow };
  }
  const flow = (action: string, ts = START) => ({ type: "control", action, ts });

  it("holds nobody back while it says nothing about it", async () => {
    const { app, worker } = await hosted({
      BACKPRESSURE_HIGH_WATER_BYTES: "2048",
      BACKPRESSURE_LOW_WATER_BYTES: "1024",
    });
    const silent = await app.browser("viewer");
    silent.take();
    for (let sent = 0; sent < 4; sent += 1) {
      await app.say(worker, "x".repeat(1024));
    }
    expect(silent.take()).toHaveLength(4);
    expect(worker.take()).toEqual([]);
  });

  it("is shown the screen and all that follows once it has fallen silent, which nobody has to say", async () => {
    const { worker, slow } = await behind();
    expect(worker.take()).toEqual([flow("flow_pause")]);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(worker.take()).toEqual([]);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(worker.take()).toEqual([
      flow("flow_resume", START + 60),
      { type: "snapshot_req", req_id: expect.any(String), ts: START + 60 },
    ]);
    expect(slow.take()).toEqual([{ type: "snapshot", screen: "$ ", cols: 80, ts: 1 }]);
    expect(vi.getTimerCount()).toBe(0);
  });

  describe("and has fallen silent for good", () => {
    const LIMIT = 2048 + 4096;
    const screen = { type: "snapshot", screen: "$ ", cols: 80, ts: 1 };
    /** One that is sent as much as is ever sent to somebody who does not say that it arrived. */
    async function full() {
      const { app, worker, slow } = await behind(true, { MAX_BUFFER_BYTES: "4096" });
      later(31);
      const quick = await app.browser("viewer", "viewer-2");
      let sent = 0;
      for (; sent < 20; sent += 1) {
        await app.say(worker, "y".repeat(500));
      }
      quick.take();
      return { app, worker, slow, quick };
    }

    it("is sent no more output than it has room for, which nobody else notices", async () => {
      const { app, worker, slow, quick } = await full();
      const unread = Buffer.byteLength(slow.sent.join(""));
      expect(unread).toBeGreaterThan(LIMIT - 2048 - 1000);
      expect(unread).toBeLessThan(LIMIT);
      slow.take();
      await app.say(worker, "more");
      await app.say(worker, screen);
      await app.say(worker, { type: "analysis", formatted: "kept", ts: 1 });
      expect(slow.take()).toMatchObject([{ type: "analysis" }]);
      expect(quick.take()).toMatchObject([typed("more"), { type: "snapshot" }, { type: "analysis" }]);
    });

    it("is shown the screen first when it reads again", async () => {
      const { app, worker, slow } = await full();
      slow.take();
      // Some of it is not enough.
      await app.say(slow, { type: "ack", bytes: 4096 });
      await app.say(worker, "left out");
      expect(slow.take()).toEqual([]);
      await app.say(slow, { type: "ack", bytes: 100_000 });
      expect(slow.take()).toEqual([screen]);
      await app.say(worker, "next");
      expect(slow.take()).toEqual([typed("next")]);
      later(100);
      await app.say(worker, "and next");
      expect(slow.take()).toEqual([typed("and next")]);
    });

    it("is hung up on when what cannot be left out is too much as well", async () => {
      const { app, worker, slow, quick } = await full();
      const note = { type: "analysis", formatted: "z".repeat(1000), ts: 1 };
      for (let sent = 0; sent < 3; sent += 1) {
        await app.say(worker, note);
      }
      expect(slow.closed).toEqual([]);
      quick.take();
      await app.say(worker, note);
      await app.say(worker, note);
      expect(slow.closed).toEqual([{ code: 1013, reason: "reading too slowly" }]);
      expect(quick.take()).toHaveLength(2);
      expect(quick.closed).toEqual([]);
    });

    it("is hung up on after as long as an idle connection lasts", async () => {
      const { app, worker, slow } = await full();
      later(BROWSER_IDLE_S - 1);
      await app.say(worker, "y");
      expect(slow.closed).toEqual([]);
      later(2);
      await app.say(worker, "y");
      expect(slow.closed).toEqual([{ code: 1013, reason: "reading too slowly" }]);
    });
  });

  it("is shown the screen before what comes next", async () => {
    const { app, worker, slow } = await behind();
    later(31);
    await app.say(worker, "next");
    expect(slow.take()).toEqual([{ type: "snapshot", screen: "$ ", cols: 80, ts: 1 }, typed("next")]);
  });

  it("is shown the screen once it has caught up, and nobody else is", async () => {
    const { app, slow } = await behind();
    const quick = await app.browser("viewer", "viewer-2");
    quick.take();
    await app.say(slow, { type: "ack", bytes: 2048 });
    expect(slow.take()).toEqual([{ type: "snapshot", screen: "$ ", cols: 80, ts: 1 }]);
    expect(quick.take()).toEqual([]);
  });

  it("is shown a screen as soon as there is one", async () => {
    const { app, worker, slow } = await behind(false);
    // So long that what it was asked when the browser came counts as lost.
    later(SCREEN_QUESTION_LOST_S);
    worker.take();
    await app.say(slow, { type: "ack", bytes: 2048 });
    expect(slow.take()).toEqual([]);
    expect(worker.take()).toMatchObject([{ type: "control", action: "flow_resume" }, { type: "snapshot_req" }]);
  });

  it("is waited for no longer when it leaves", async () => {
    const { app, worker, slow } = await behind();
    worker.take();
    await app.hangUp(slow);
    expect(worker.take()).toEqual([flow("flow_resume")]);
  });

  it("holds a worker back that comes meanwhile, and only while it does", async () => {
    const { app } = await behind();
    const second = await app.connect("/ws/worker/s1/term", { token: WORKER_TOKEN });
    expect(second.take()).toEqual([flow("flow_pause"), expect.objectContaining({ type: "snapshot_req" })]);
  });

  it("holds the worker back, and is shown the screen once it has caught up", async () => {
    const { app, worker } = await hosted({
      BACKPRESSURE_HIGH_WATER_BYTES: "2048",
      BACKPRESSURE_LOW_WATER_BYTES: "1024",
    });
    const slow = await app.browser("viewer");
    await app.say(slow, { type: "ack", bytes: 0 });
    // What it was sent on arriving counts, as the browser counts it.
    const greeted = Buffer.byteLength(slow.sent.join(""));
    slow.take();
    await app.say(worker, "\u00e9".repeat((2048 - greeted) / 2));
    expect(worker.take()).toEqual([]);
    await app.say(worker, "xx");
    expect(worker.take()).toEqual([{ type: "control", action: "flow_pause", ts: START }]);
    expect(slow.take()).toHaveLength(2);
    await app.say(worker, "left out");
    await app.say(worker, { type: "analysis", formatted: "not left out", ts: 1 });
    later(SCREEN_QUESTION_LOST_S);
    expect(slow.take()).toMatchObject([{ type: "analysis" }]);
    await app.say(slow, { type: "ack", bytes: 4096 });
    expect(worker.take()).toMatchObject([{ type: "control", action: "flow_resume" }, { type: "snapshot_req" }]);
    await app.say(worker, "again");
    expect(slow.take()).toEqual([typed("again")]);
  });
});
