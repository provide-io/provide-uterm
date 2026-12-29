//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { encodeControlFrame } from "../control-channel/index.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, hijacked, hosted, stubWorkerd } from "../testing/cf-session.ts";
import { attachmentFields, Session } from "./index.ts";
import { SqliteStateStore } from "./store.ts";

const START = 1_800_000_000;

beforeEach(async () => {
  await stubWorkerd();
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance"] });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const later = (seconds: number): void => void vi.advanceTimersByTime(seconds * 1000);
const error = (message: string) => ({ type: "error", message });
const typed = (data: string) => ({ type: "term", data });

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
    expect(attachmentFields(admin).hijack_id).toBeDefined();
    await app.say(admin, { type: "hijack_release" });
    expect(attachmentFields(admin).hijack_id).toBeUndefined();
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
    for (const type of ["hijack_step", "hijack_request"]) {
      await app.say(admin, { type });
      expect(admin.take()).toEqual([error("no_worker")]);
    }
    await app.say(admin, { type: "hijack_release" });
    expect(admin.take()).toMatchObject([error("no_worker"), { type: "hijack_state", hijacked: false }]);
  });

  it("lasts as long as its browser says it is there", async () => {
    const { app, admin } = await hijacked();
    const viewer = await app.browser("viewer");
    viewer.take();
    later(50);
    await app.say(admin, { type: "heartbeat" });
    const [ack, state] = admin.take();
    expect(ack).toEqual({ type: "heartbeat_ack", lease_expires_at: START + 110, ts: START + 50 });
    expect(state).toMatchObject({ type: "hijack_state", owner: "me", lease_expires_at: START + 110 });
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
    const turns = vi.spyOn(Session.prototype, "exclusive");
    const { app, worker, admin } = await hijacked();
    // Somebody else has the turn, so both wait for it.
    let end: () => void = () => undefined;
    const busy = new Promise<void>((resolve) => (end = resolve));
    const other = (turns.mock.contexts[0] as Session).exclusive(() => busy);
    const given = app.runtime.webSocketMessage(admin, encodeControlFrame({ type: "hijack_release" }));
    const gone = app.runtime.webSocketClose(admin, 1000);
    await new Promise((resolve) => setImmediate(resolve));
    expect(turns).toHaveBeenCalledTimes(4);
    end();
    await Promise.all([other, given, gone]);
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
    const after = await app.browser("viewer", "admin-1");
    after.take();
    await app.say(after, { type: "resume", token });
    expect(after.take()[0]).toMatchObject({ type: "hello", role: "viewer", can_hijack: false });
    expect(worker.take()).toEqual([]);
  });

  it("gives no more than the token was for", async () => {
    const { app } = await hosted();
    const viewer = await app.browser("viewer", "admin-1");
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

  it("leaves records belonging to another worker alone", async () => {
    const app = new Deployment();
    const browser = await app.browser();
    browser.take();
    const rows = vi.spyOn(SqliteStateStore.prototype, "getResumeToken").mockReturnValueOnce({
      token: "unused",
      worker_id: "other",
      role: "viewer",
      was_hijack_owner: false,
      created_at: START,
      expires_at: START + 60,
    });
    const revoke = vi.spyOn(SqliteStateStore.prototype, "revokeResumeToken");
    await app.say(browser, { type: "resume", token: "unused" });
    expect(rows).toHaveBeenCalledOnce();
    expect(revoke).not.toHaveBeenCalled();
    expect(browser.take()).toEqual([]);
  });

  it("says whether there is a worker", async () => {
    const app = new Deployment();
    const before = await app.browser();
    const after = await app.browser();
    after.take();
    await app.say(after, { type: "resume", token: String(before.take()[0]?.resume_token) });
    expect(after.take()[0]).toMatchObject({ resumed: true, worker_online: false });
  });

  it("puts the lease away before the worker is told to wait", async () => {
    const { app, worker, admin, token } = await hijacked();
    const stored = () => app.ctx.db.prepare("SELECT owner, lease_expires_at FROM session_state").get();
    await app.hangUp(admin);
    expect(stored()).toEqual({ owner: null, lease_expires_at: null });
    const after = await app.browser();
    let known: unknown;
    vi.spyOn(worker, "send").mockImplementationOnce(() => {
      known = stored();
    });
    later(5);
    await app.say(after, { type: "resume", token });
    expect(known).toEqual({ owner: `browser:${token}`, lease_expires_at: START + 65 });
    // From then on it is held in the name of what came with it.
    const [{ token: next } = {}] = app.ctx.db
      .prepare("SELECT token FROM resume_tokens WHERE was_hijack_owner = 0 ORDER BY rowid DESC")
      .all();
    expect(stored()).toEqual({ owner: `browser:${next}`, lease_expires_at: START + 65 });
  });

  it("leaves the hijack to others when the worker cannot be told", async () => {
    const { app, worker, admin, token } = await hijacked();
    await app.hangUp(admin);
    const after = await app.browser();
    const other = await app.browser("admin", "admin-2");
    worker.broken = true;
    await app.say(after, { type: "resume", token });
    await app.worker();
    other.take();
    await app.say(other, { type: "hijack_request" });
    expect(other.take()).toMatchObject([{ type: "hijack_state", owner: "me" }]);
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
