//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { encodeControlFrame } from "../control-channel/index.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, stubWorkerd } from "../testing/cf-session.ts";
import { BROWSER_FRAMES_PER_S, configFromEnv, Session } from "./index.ts";

const START = 1_800_000_000;

beforeEach(async () => {
  await stubWorkerd();
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance"] });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const later = (seconds: number): void => void vi.advanceTimersByTime(seconds * 1000);
const error = (message: string) => ({ type: "error", message });
const typed = (data: string) => ({ type: "term", data });

/** A session with a worker, and nothing said yet. */
async function hosted(settings: Record<string, unknown> = {}) {
  const app = new Deployment("s1", settings);
  const worker = await app.worker();
  return { app, worker };
}

/** One of them that an admin has hijacked. */
async function hijacked(settings: Record<string, unknown> = {}) {
  const { app, worker } = await hosted(settings);
  const admin = await app.browser();
  await app.say(admin, { type: "hijack_request" });
  worker.take();
  const frames = admin.take();
  return { app, worker, admin, frames, token: String(frames[0]?.resume_token) };
}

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
    expect(hello?.resume_token).toMatch(/^[\w-]{43}$/);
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
    // Nor by a token from before it was switched off.
    app.store.createResumeToken("before", "s1", "admin", 300);
    await app.say(browser, { type: "resume", token: "before" });
    expect(browser.take()).toEqual([]);
    // Its lease is in the name of its socket then.
    await app.say(browser, { type: "hijack_request" });
    expect(browser.take()).toMatchObject([{ type: "hijack_state", owner: "me" }]);
    await app.hangUp(browser);
    expect(app.ctx.db.prepare("SELECT hijack_id FROM session_state").get()).toEqual({ hijack_id: null });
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
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    const { app, worker } = await hosted({ MAX_BUFFER_BYTES: "1024" });
    const browser = await app.browser();
    browser.take();
    await app.say(worker, "x".repeat(1024));
    await app.say(worker, "x".repeat(1025));
    expect(browser.take()).toHaveLength(1);
    expect(warn).toHaveBeenCalledOnce();
    warn.mockRestore();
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
    // What it says besides is counted for itself.
    await app.say(admin, { type: "ping" });
    expect(admin.take()).toMatchObject([{ type: "heartbeat" }]);
    later(1);
    await app.say(admin, "x");
    expect(admin.take()).toEqual([]);
  });
});

describe("the hijack", () => {
  it("pauses the worker and is shown to everybody", async () => {
    const { app, worker } = await hosted();
    const admin = await app.browser();
    const viewer = await app.browser("viewer");
    admin.take();
    viewer.take();
    await app.say(admin, { type: "hijack_request" });
    expect(worker.take()).toEqual([{ type: "control", action: "pause", owner: "browser", lease_s: 60, ts: START }]);
    const stands = { type: "hijack_state", hijacked: true, lease_expires_at: START + 60 };
    expect(admin.take()).toMatchObject([{ ...stands, owner: "me" }]);
    expect(viewer.take()).toMatchObject([{ ...stands, owner: "other" }]);

    later(10);
    await app.say(admin, { type: "hijack_request" });
    expect(worker.take()).toEqual([]);
    expect(admin.take()).toMatchObject([{ owner: "me", lease_expires_at: START + 70 }]);

    await app.say(admin, { type: "hijack_step" });
    expect(worker.take()).toMatchObject([{ type: "control", action: "step", owner: "browser", lease_s: 0 }]);
    viewer.take();
    await app.say(admin, { type: "hijack_release" });
    expect(worker.take()).toMatchObject([{ type: "control", action: "resume", owner: "browser", lease_s: 0 }]);
    expect(viewer.take()).toMatchObject([{ type: "hijack_state", hijacked: false, owner: null }]);
  });

  it("does not tell the worker what the browser comes back with", async () => {
    const { app, worker } = await hosted();
    const admin = await app.browser();
    const token = String(admin.take()[0]?.resume_token);
    await app.say(admin, { type: "hijack_request" });
    await app.say(admin, { type: "hijack_release" });
    expect(worker.sent.join("")).not.toContain(token);
  });

  it("is refused to whoever may not have it", async () => {
    const { app, admin, worker } = await hijacked();
    const operator = await app.browser("operator");
    const other = await app.browser("admin", "admin-2");
    operator.take();
    other.take();
    await app.say(operator, { type: "hijack_request" });
    expect(operator.take()).toEqual([error("hijack_requires_admin")]);
    for (const [type, message] of [
      ["hijack_request", "already_hijacked"],
      ["hijack_step", "not_owner"],
      ["hijack_release", "not_owner"],
    ] as const) {
      await app.say(other, { type });
      expect(other.take()).toEqual([error(message)]);
    }
    await app.say(admin, { type: "hijack_release" });
    await app.say(admin, { type: "hijack_step" });
    expect(admin.take().at(-1)).toEqual(error("not_owner"));
    await app.say(worker, { type: "worker_hello", input_mode: "open" });
    admin.take();
    await app.say(admin, { type: "hijack_request" });
    expect(admin.take()).toEqual([error("hijack_unavailable_in_open_mode")]);
  });

  it("needs a worker", async () => {
    const app = new Deployment();
    const admin = await app.browser();
    admin.take();
    await app.say(admin, { type: "hijack_request" });
    expect(admin.take()).toEqual([error("no_worker")]);

    const worker = await app.worker();
    worker.broken = true;
    admin.take();
    await app.say(admin, { type: "hijack_request" });
    expect(worker.closed).toEqual([{ code: 1011, reason: "worker send failed" }]);
    expect(admin.take()).toMatchObject([{ type: "worker_disconnected" }, error("no_worker")]);
    await app.say(admin, "ls\r");
    expect(admin.take()).toEqual([error("not_hijacked")]);
    expect(app.ctx.db.prepare("SELECT hijack_id FROM session_state").get()).toEqual({ hijack_id: null });
  });

  it("is given up although the worker has gone", async () => {
    const { app, worker, admin } = await hijacked();
    await app.hangUp(worker);
    admin.take();
    await app.say(admin, { type: "hijack_step" });
    expect(admin.take()).toEqual([error("no_worker")]);
    await app.say(admin, { type: "hijack_release" });
    expect(admin.take()).toMatchObject([error("no_worker"), { type: "hijack_state", hijacked: false }]);
  });

  it("lasts as long as its browser says it is there", async () => {
    const { app, admin } = await hijacked();
    const viewer = await app.browser("viewer");
    viewer.take();
    later(50);
    await app.say(admin, { type: "heartbeat" });
    expect(admin.take()).toMatchObject([
      { type: "heartbeat_ack", lease_expires_at: START + 110 },
      { type: "hijack_state", owner: "me", lease_expires_at: START + 110 },
    ]);
    viewer.take();
    await app.say(viewer, { type: "heartbeat" });
    expect(viewer.take()).toEqual([]);
    later(50);
    await app.ring();
    await app.say(admin, "ls\r");
    expect(admin.take()).toEqual([]);
    later(60);
    await app.say(admin, { type: "heartbeat" });
    expect(admin.take()).toEqual([]);
  });

  it("lasts as long in the next runtime", async () => {
    const { app, admin } = await hijacked();
    later(50);
    await app.say(admin, { type: "heartbeat" });
    later(50);
    const [worker, adminNow] = app.evict() as [FakeSocket, FakeSocket];
    await app.say(adminNow, "ls\r");
    expect(worker.take()).toEqual([typed("ls\r")]);
  });

  it("is ended once when it is given up by a browser that leaves", async () => {
    const { app, worker, admin } = await hijacked();
    const given = app.runtime.webSocketMessage(admin, encodeControlFrame({ type: "hijack_release" }));
    const gone = app.runtime.webSocketClose(admin, 1000);
    await Promise.all([given, gone]);
    await app.ctx.settle();
    expect(worker.take()).toMatchObject([{ type: "control", action: "resume", owner: "browser" }]);
  });

  it("goes with its browser", async () => {
    const { app, worker, admin } = await hijacked();
    const viewer = await app.browser("viewer");
    viewer.take();
    await app.hangUp(admin);
    expect(worker.take()).toMatchObject([{ action: "resume", owner: "browser_disconnected" }]);
    expect(viewer.take()).toMatchObject([{ type: "hijack_state", hijacked: false }]);
    expect(app.ctx.db.prepare("SELECT hijack_id FROM session_state").get()).toEqual({ hijack_id: null });
  });
});

describe("coming back", () => {
  it("gives back the role and a new token, once", async () => {
    const { app } = await hosted();
    const before = await app.browser("operator");
    const token = String(before.take()[0]?.resume_token);
    await app.hangUp(before);
    const after = await app.browser("operator");
    const own = after.take()[0]?.resume_token;
    await app.say(after, { type: "resume", token });
    const [hello, state] = after.take();
    expect(hello).toMatchObject({ type: "hello", resumed: true, role: "operator", worker_online: true });
    expect(hello?.resume_token).not.toBe(own);
    expect(state).toMatchObject({ type: "hijack_state", hijacked: false });
    await app.say(after, { type: "resume", token });
    expect(after.take()).toEqual([]);
  });

  it("gives back the hijack", async () => {
    const { app, worker, admin, token } = await hijacked();
    await app.say(worker, { type: "snapshot", screen: "$ ", ts: 1 });
    await app.hangUp(admin);
    worker.take();
    const viewer = await app.browser("viewer");
    const after = await app.browser();
    after.take();
    viewer.take();
    await app.say(after, { type: "resume", token });
    expect(worker.take()).toMatchObject([{ type: "control", action: "pause", owner: "browser", lease_s: 60 }]);
    expect(viewer.take()).toMatchObject([{ type: "hijack_state", hijacked: true, owner: "other" }]);
    expect(after.take()).toMatchObject([
      { type: "hijack_state", owner: "me" },
      { type: "hello", resumed: true, can_hijack: true },
      { type: "hijack_state", owner: "me" },
      { type: "snapshot", screen: "$ " },
    ]);
    await app.say(after, "ls\r");
    expect(worker.take()).toEqual([typed("ls\r")]);

    // And it is that browser's in the next runtime too.
    const [workerNow, , afterNow] = app.evict() as [FakeSocket, FakeSocket, FakeSocket];
    await app.say(afterNow, "pwd\r");
    expect(workerNow.take()).toEqual([typed("pwd\r")]);
  });

  it("gives the hijack back again by the token that came with it", async () => {
    const { app, worker, admin, token } = await hijacked();
    await app.hangUp(admin);
    const second = await app.browser();
    second.take();
    await app.say(second, { type: "resume", token });
    const next = second.take().find(({ type }) => type === "hello")?.resume_token;
    // The runtime ends, and with it what it knew. The connection is lost later.
    const [, secondNow] = app.evict() as [FakeSocket, FakeSocket];
    await app.hangUp(secondNow);
    worker.take();
    const third = await app.browser();
    third.take();
    await app.say(third, { type: "resume", token: String(next) });
    expect(third.take()).toContainEqual(expect.objectContaining({ type: "hijack_state", owner: "me" }));
  });

  it("gives no hijack to who had none, or where everybody types", async () => {
    const { app, worker } = await hosted();
    const before = await app.browser();
    const token = String(before.take()[0]?.resume_token);
    await app.hangUp(before);
    const after = await app.browser();
    after.take();
    await app.say(after, { type: "resume", token });
    expect(after.take()).toMatchObject([
      { type: "hello", role: "admin", resumed: true },
      { type: "hijack_state", hijacked: false },
    ]);

    await app.say(after, { type: "hijack_request" });
    const driver = after.take();
    expect(driver).toMatchObject([{ type: "hijack_state", owner: "me" }]);
    const own = app.ctx.db.prepare("SELECT token FROM resume_tokens ORDER BY rowid DESC").get()?.token;
    await app.hangUp(after);
    await app.say(worker, { type: "worker_hello", input_mode: "open" });
    worker.take();
    const last = await app.browser();
    last.take();
    await app.say(last, { type: "resume", token: String(own) });
    expect(last.take()).toMatchObject([
      { type: "hello", resumed: true },
      { type: "hijack_state", hijacked: false },
    ]);
    expect(worker.take()).toEqual([]);
  });

  it("does not lose the hijack to the connection it left", async () => {
    const { app, worker, admin, token } = await hijacked();
    const after = await app.browser();
    await app.say(after, { type: "resume", token });
    expect(worker.take()).toEqual([]);
    admin.take();
    await app.say(admin, "ls\r");
    expect(admin.take()).toEqual([error("not_owner")]);
    await app.hangUp(admin);
    after.take();
    await app.say(after, "ls\r");
    expect(after.take()).toEqual([]);
    expect(worker.take()).toEqual([typed("ls\r")]);
  });

  it("gives back no more than the browser may do now", async () => {
    const { app, worker, admin, token } = await hijacked();
    await app.hangUp(admin);
    worker.take();
    const after = await app.browser("viewer");
    after.take();
    await app.say(after, { type: "resume", token });
    expect(after.take()[0]).toMatchObject({ type: "hello", role: "viewer", can_hijack: false });
    expect(worker.take()).toEqual([]);
  });

  it("gives no more than the token was for", async () => {
    const { app } = await hosted();
    const viewer = await app.browser("viewer");
    const token = String(viewer.take()[0]?.resume_token);
    const admin = await app.browser();
    admin.take();
    await app.say(admin, { type: "resume", token });
    expect(admin.take()[0]).toMatchObject({ role: "viewer", can_hijack: false });
    await app.say(admin, { type: "hijack_request" });
    expect(admin.take()).toEqual([error("hijack_requires_admin")]);
  });

  it("is a viewer by a token of a role there is none of", async () => {
    const { app } = await hosted();
    const before = await app.browser();
    const token = String(before.take()[0]?.resume_token);
    app.ctx.db.exec("UPDATE resume_tokens SET role = 'root'");
    const after = await app.browser();
    after.take();
    await app.say(after, { type: "resume", token });
    expect(after.take()[0]).toMatchObject({ role: "viewer" });
  });

  it("is silent about a token that is not good", async () => {
    const { app, admin, token } = await hijacked();
    const other = await app.browser("admin", "admin-2");
    await app.hangUp(admin);
    await app.say(other, { type: "hijack_request" });
    const after = await app.browser();
    after.take();
    await app.say(after, { type: "resume", token: "unknown" });
    expect(after.take()).toEqual([]);
    // Somebody took the hijack in between.
    await app.say(after, { type: "resume", token });
    expect(after.take()).toEqual([]);
    app.ctx.db.exec("UPDATE resume_tokens SET worker_id = 's2'");
    const [row] = app.ctx.db.prepare("SELECT token FROM resume_tokens").all();
    await app.say(after, { type: "resume", token: String(row?.token) });
    expect(after.take()).toEqual([]);
  });

  it("does not give back a hijack of a worker that is not there", async () => {
    const { app, worker, admin, token } = await hijacked();
    await app.hangUp(admin);
    await app.hangUp(worker);
    const after = await app.browser();
    after.take();
    await app.say(after, { type: "resume", token });
    expect(after.take()).toEqual([]);
    expect(app.ctx.db.prepare("SELECT hijack_id FROM session_state").get()).toEqual({ hijack_id: null });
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

  it("is passed among the browsers", async () => {
    const { app, worker, first, second } = await together();
    first.take();
    second.take();
    await app.say(first, { type: "presence_update", typing: true });
    expect(second.take()).toMatchObject([{ type: "presence_update", typing: true }]);
    await app.say(second, { type: "queued_input", keys: "ls" });
    expect(first.take()).toMatchObject([{ type: "queued_input", keys: "ls" }]);
    expect(second.take()).toEqual([]);

    await app.say(second, { type: "control_request" });
    expect(first.take()).toEqual([]);
    await app.say(first, { type: "hijack_request" });
    first.take();
    await app.say(first, { type: "control_request" });
    expect(first.take()).toEqual([]);
    await app.say(second, { type: "control_request" });
    expect(first.take()).toMatchObject([{ type: "control_request" }]);
    worker.take();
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

  it("is refused when nobody here knows it", async () => {
    const { app, worker } = await hosted();
    const browser = await app.browser();
    browser.take();
    await app.say(browser, { type: "analyze_req" });
    expect(browser.take()).toEqual([error("unsupported frame type: analyze_req")]);
    expect(worker.take()).toEqual([]);
  });
});

describe("a browser that does not keep up", () => {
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
    expect(slow.take()).toMatchObject([{ type: "analysis" }]);
    await app.say(slow, { type: "ack", bytes: 4096 });
    expect(worker.take()).toMatchObject([{ type: "control", action: "flow_resume" }, { type: "snapshot_req" }]);
    await app.say(worker, "again");
    expect(slow.take()).toEqual([typed("again")]);
  });
});
