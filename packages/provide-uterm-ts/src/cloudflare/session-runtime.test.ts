//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hashToken } from "../serverauth/token-hash.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { type Asked, Deployment, ORIGIN, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";
import { browserRole, KV_REFRESH_S, SessionRuntime } from "./index.ts";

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

/** What a refusal says. */
async function refusal(response: Response): Promise<unknown> {
  return { status: response.status, ...((await response.json()) as object) };
}

describe("who is let in", () => {
  it("does not start on settings that are not safe", () => {
    const { ctx, env } = new Deployment();
    expect(() => new SessionRuntime(ctx, { ...env, WORKER_BEARER_TOKEN: "short" } as never)).toThrow(
      "WORKER_BEARER_TOKEN",
    );
    expect(() => new SessionRuntime(ctx, { ...env, AUTH_MODE: "none" } as never)).toThrow("AUTH_MODE");
  });

  it.each(["/ws/worker/s1/term", "/ws/raw/s1/term"])("is nobody without the worker's token on %s", async (path) => {
    const app = new Deployment();
    const denied = { status: 403, error: "worker authentication required" };
    expect(await refusal(await app.upgrade(path))).toEqual(denied);
    expect(await refusal(await app.upgrade(path, { token: `${WORKER_TOKEN}x` }))).toEqual(denied);
    expect(await refusal(await app.upgrade(path, { token: await tokenFor("root", ["admin"]) }))).toEqual(denied);
    expect(app.ctx.sockets).toEqual([]);
    expect(app.ctx.rows("runtime_activations")).toBe(0);
    expect((await app.upgrade(path, { token: WORKER_TOKEN })).status).toBe(101);
  });

  it("is the agent of a tunnel by the tunnel's own token, until that is revoked", async () => {
    const app = new Deployment();
    app.register({ worker_token_hash: hashToken("tunnel-token") });
    const path = "/ws/worker/s1/term";
    expect((await app.upgrade(path, { token: "tunnel-token" })).status).toBe(101);
    expect((await app.upgrade(path, { token: "another" })).status).toBe(403);
    app.register({ worker_token_hash: null });
    later(60);
    expect((await app.upgrade(path, { token: "tunnel-token" })).status).toBe(403);
  });

  it("is a browser by its caller's token", async () => {
    const app = new Deployment();
    const path = "/ws/browser/s1/term";
    expect(await refusal(await app.upgrade(path))).toEqual({ status: 401, error: "authentication required" });
    expect(await refusal(await app.upgrade(path, { token: "x.y.z" }))).toMatchObject({
      status: 401,
      error: "invalid token",
    });
    const expired = await tokenFor("user-1", ["admin"], { exp: START - 3600 });
    expect((await app.upgrade(path, { token: expired })).status).toBe(401);
    expect((await app.upgrade(path, { token: WORKER_TOKEN })).status).toBe(401);
    expect(app.ctx.rows("runtime_activations")).toBe(0);
    expect(app.ctx.rows("resume_tokens")).toBe(0);
    expect((await app.upgrade(path, { token: await tokenFor("user-1", ["viewer"]) })).status).toBe(101);
  });

  it("raises whose session it is, and nobody else", async () => {
    const app = new Deployment();
    app.register({ visibility: "public", owner: "ann" });
    for (const [who, role] of [
      ["ann", "operator"],
      ["bob", "viewer"],
    ] as const) {
      const browser = await app.connect("/ws/browser/s1/term", { token: await tokenFor(who, ["viewer"]) });
      expect(browser.take()[0]).toMatchObject({ type: "hello", role });
    }
  });

  it("starts the session when it comes in, and not when it asks for what there is not", async () => {
    const app = new Deployment();
    const admin = { token: await tokenFor("root", ["admin"]) };
    const bad = { ...admin, method: "POST", body: { lease_s: "soon" } };
    expect((await app.ask("/worker/s1/hijack/acquire", bad)).status).toBe(400);
    expect(app.ctx.rows("runtime_activations")).toBe(0);
    await app.browser();
    expect(app.ctx.rows("runtime_activations")).toBe(1);
    const other = new Deployment();
    await other.worker();
    expect(other.ctx.rows("runtime_activations")).toBe(1);
  });

  it("says how the session lost its worker", async () => {
    const app = new Deployment();
    const admin = { token: await tokenFor("root", ["admin"]) };
    const state = async (): Promise<unknown> =>
      ((await (await app.ask("/api/sessions/s1", admin)).json()) as Record<string, unknown>).lifecycle_state;
    await app.hangUp(await app.worker());
    expect(await state()).toBe("stopped");
    const worker = await app.worker();
    expect(await state()).toBe("running");
    await app.runtime.webSocketError(worker);
    expect(await state()).toBe("error");
  });

  it("leaves nothing behind when it may not see the session", async () => {
    const app = new Deployment();
    app.register({ visibility: "private", owner: "ann" });
    const mallory = { token: await tokenFor("mallory", ["operator"]) };
    expect((await app.upgrade("/ws/browser/s1/term", mallory)).status).toBe(403);
    expect((await app.ask("/api/sessions/s1", mallory)).status).toBe(403);
    expect(app.ctx.rows("runtime_activations")).toBe(0);
    expect(app.ctx.rows("session_meta")).toBe(0);
    expect((await app.ask("/api/sessions/s1", { token: await tokenFor("ann", ["viewer"]) })).status).toBe(200);
    expect(app.ctx.rows("runtime_activations")).toBe(1);
    expect(app.ctx.rows("session_meta")).toBe(1);
  });

  it("is a browser by the cookie of a share of this session", async () => {
    const app = new Deployment();
    app.register({
      visibility: "public",
      share_token_hash: hashToken("look"),
      control_token_hash: hashToken("drive"),
      expires_at: START + 100,
    });
    const cookie = (token: string): Asked => ({ headers: { Cookie: `uterm_tunnel_s1=${token}` } });
    const viewer = await app.connect("/ws/browser/s1/term", cookie("look"));
    expect(viewer.take()[0]).toMatchObject({ type: "hello", role: "viewer", can_hijack: false });
    const driver = await app.connect("/ws/browser/s1/term", cookie("drive"));
    expect(driver.take()[0]).toMatchObject({ type: "hello", role: "admin", can_hijack: true });
    expect((await app.upgrade("/ws/browser/s1/term", cookie("other"))).status).toBe(401);
    later(101);
    expect((await app.upgrade("/ws/browser/s1/term", cookie("look"))).status).toBe(401);
  });

  it.each(["private", "operator", "public"])(
    "watches a %s session that a link of it was given for",
    async (visibility) => {
      const app = new Deployment();
      app.register({ visibility, owner: "ann", share_token_hash: hashToken("look"), expires_at: START + 100 });
      const link = (token: string, session = "s1"): Asked => ({
        headers: { Cookie: `uterm_tunnel_${session}=${token}` },
      });
      const guest = await app.connect("/ws/browser/s1/term", link("look"));
      expect(guest.take()[0]).toMatchObject({ type: "hello", role: "viewer", can_hijack: false });
      expect((await app.ask("/api/sessions/s1", link("look"))).status).toBe(200);
      const mallory = await tokenFor("mallory", ["viewer"]);
      const alone = visibility === "public" ? 200 : 403;
      for (const shown of [link("made-up"), link("look", "s2")]) {
        expect((await app.ask("/api/sessions/s1", shown)).status).toBe(401);
        expect((await app.ask("/api/sessions/s1", { ...shown, token: mallory })).status).toBe(alone);
      }
      later(101);
      expect((await app.ask("/api/sessions/s1", link("look"))).status).toBe(401);
    },
  );

  it.each(["look", "drive"])("changes nothing of a session by its link: %s", async (link) => {
    const app = new Deployment();
    app.register({
      visibility: "private",
      owner: "ann",
      share_token_hash: hashToken("look"),
      control_token_hash: hashToken("drive"),
    });
    const headers = { Cookie: `uterm_tunnel_s1=${link}` };
    const ask = async (who: string, method: string, path = "", body?: unknown): Promise<number> =>
      (await app.ask(`/api/sessions/s1${path}`, { method, body, headers, token: await tokenFor(who, ["viewer"]) }))
        .status;
    expect(await ask("carl", "PATCH", "", { visibility: "public" })).toBe(403);
    expect(await ask("carl", "POST", "/webhooks", { url: "https://hooks.example.com/" })).toBe(403);
    expect(await ask("carl", "DELETE")).toBe(403);
    expect(app.kv.session("s1")).toMatchObject({ visibility: "private" });
    // Whose it is does not lose it by opening the link.
    expect(await ask("ann", "PATCH", "", { visibility: "operator" })).toBe(200);
  });

  it("is no page of another site", async () => {
    const app = new Deployment();
    const token = await tokenFor("user-1", ["admin"]);
    const path = "/ws/browser/s1/term";
    const from = (Origin: string): Asked => ({ token, headers: { Origin } });
    expect(await refusal(await app.upgrade(path, from("https://evil.example.test")))).toEqual({
      status: 403,
      error: "cross_site_blocked",
    });
    expect(app.ctx.sockets).toEqual([]);
    expect((await app.upgrade(path, from(ORIGIN))).status).toBe(101);
  });

  it.each([
    ["private", "viewer", "user-2", 403],
    ["private", "operator", "user-2", 403],
    ["private", "viewer", "user-1", 101],
    ["private", "admin", "user-2", 101],
    ["operator", "viewer", "user-2", 403],
    ["operator", "operator", "user-2", 101],
    ["operator", "viewer", "user-1", 101],
    ["public", "viewer", "user-2", 101],
  ])("sees a %s session as %s %s: %i", async (visibility, role, subject, status) => {
    const app = new Deployment();
    app.register({ visibility, owner: "user-1" });
    const response = await app.upgrade("/ws/browser/s1/term", { token: await tokenFor(subject, [role]) });
    expect(response.status).toBe(status);
    if (status === 403) {
      expect(await response.json()).toEqual({ error: "forbidden" });
    }
  });

  it("is an admin only while nobody can say whose session it is", async () => {
    const app = new Deployment();
    app.kv.broken = true;
    const path = "/ws/browser/s1/term";
    expect((await app.upgrade(path, { token: await tokenFor("user-1", ["operator"]) })).status).toBe(404);
    expect((await app.upgrade(path, { token: await tokenFor("root", ["admin"]) })).status).toBe(101);
  });

  it("says nothing of a deleted session to a stranger", async () => {
    const app = new Deployment();
    await app.worker();
    app.ctx.db.exec("UPDATE session_state SET deleted_at = 1");
    app.evict();
    expect((await app.upgrade("/ws/browser/s1/term")).status).toBe(401);
    const token = await tokenFor("root", ["admin"]);
    expect(await refusal(await app.upgrade("/ws/browser/s1/term", { token }))).toEqual({
      status: 404,
      error: "not_found",
      path: "/ws/browser/s1/term",
    });
    expect((await app.upgrade("/ws/worker/s1/term", { token: WORKER_TOKEN })).status).toBe(404);
  });

  it("finds nothing at a path that nothing serves", async () => {
    const app = new Deployment();
    const token = await tokenFor("root", ["admin"]);
    expect((await app.ask("/ws/browser/s1/term")).status).toBe(401);
    expect((await app.ask("/ws/browser/s1/term", { token })).status).toBe(404);
    expect((await app.upgrade("/elsewhere", { token })).status).toBe(404);
  });
});

describe("a worker", () => {
  it("is announced to whoever is watching, and to the registry", async () => {
    const app = new Deployment();
    app.register({ display_name: "one", owner: "user-1", visibility: "operator" });
    const browser = await app.browser();
    expect(browser.take()[0]).toMatchObject({ type: "hello", worker_online: false });
    const raw = await app.connect("/ws/raw/s1/term", { token: WORKER_TOKEN });
    await app.worker();
    expect(browser.take()).toEqual([{ type: "worker_connected", worker_id: "s1", ts: START }]);
    expect(raw.sent).toEqual(["\r\n[worker connected]\r\n"]);
    expect(app.kv.session("s1")).toMatchObject({
      connected: true,
      hijacked: false,
      display_name: "one",
      owner: "user-1",
      visibility: "operator",
    });
    expect(app.ctx.alarmAt).toBe((START + KV_REFRESH_S) * 1000);
  });

  it("has the object woken, which nobody else does, and counts it as used", async () => {
    const app = new Deployment();
    const raw = await app.connect("/ws/raw/s1/term", { token: WORKER_TOKEN });
    expect(browserRole(raw, { mode: "jwt" })).toBe("admin");
    expect(app.ctx.rows("runtime_activations")).toBe(1);
    expect(app.ctx.alarmAt).toBeUndefined();
    await app.browser();
    // Only once, when the sign-in ends.
    expect(app.ctx.alarmAt).toBeGreaterThan((START + 80_000) * 1000);
    await app.worker();
    expect(app.ctx.alarmAt).toBe((START + KV_REFRESH_S) * 1000);
  });

  it("gives way to the next one, which it does not outlive", async () => {
    const app = new Deployment();
    const browser = await app.browser();
    const first = await app.worker();
    const second = await app.worker();
    expect(first.closed).toEqual([{ code: 4409, reason: "another connection of this worker took over" }]);
    browser.take();

    await app.hangUp(first);
    expect(browser.take()).toEqual([]);
    expect(app.kv.session("s1")).toMatchObject({ connected: true });

    first.readyState = 1;
    await app.say(first, "late");
    expect(first.closed.at(-1)).toEqual({ code: 4409, reason: "another connection of this worker took over" });
    expect(first.closed).toHaveLength(3);
    expect(browser.take()).toEqual([]);

    await app.say(second, "now");
    expect(browser.take()).toEqual([{ type: "term", data: "now" }]);
  });

  it.each(["close", "error"] as const)("is missed when it goes by %s", async (how) => {
    const app = new Deployment();
    const browser = await app.browser();
    const worker = await app.worker();
    const raw = await app.connect("/ws/raw/s1/term", { token: WORKER_TOKEN });
    browser.take();
    await app.hangUp(worker, how);
    await app.hangUp(worker, how);
    expect(browser.take()).toEqual([{ type: "worker_disconnected", worker_id: "s1", ts: START }]);
    expect(raw.sent).toEqual(["\r\n[worker disconnected]\r\n"]);
    expect(app.kv.session("s1")).toMatchObject({ connected: false, lifecycle_state: "stopped" });
  });

  it("is paused at once when it comes back to a session that is hijacked", async () => {
    const app = new Deployment();
    const first = await app.worker();
    const browser = await app.browser();
    await app.say(browser, { type: "hijack_request" });
    await app.hangUp(first);
    later(20);
    const second = await app.worker();
    expect(second.take()).toEqual([
      { type: "control", action: "pause", owner: "browser", lease_s: 40, ts: START + 20 },
      { type: "control", action: "flow_resume", ts: START + 20 },
      { type: "snapshot_req", req_id: expect.any(String), ts: START + 20 },
    ]);
  });

  it("is turned away from a hijacked session when it cannot be paused", async () => {
    const app = new Deployment();
    const first = await app.worker();
    const browser = await app.browser();
    await app.say(browser, { type: "hijack_request" });
    browser.take();
    const { WebSocketPair } = globalThis as unknown as { WebSocketPair: new () => { 1: FakeSocket } };
    vi.stubGlobal(
      "WebSocketPair",
      class extends WebSocketPair {
        constructor() {
          super();
          this[1].broken = true;
        }
      },
    );
    const response = await app.upgrade("/ws/worker/s1/term", { token: WORKER_TOKEN });
    expect(await refusal(response)).toEqual({ status: 409, error: "worker replacement rejected" });
    expect(app.ctx.sockets.at(-1)?.closed).toEqual([{ code: 1011, reason: "failed to restore active lease" }]);
    expect(first.closed).toEqual([]);
    await app.say(first, "still here");
    expect(browser.take()).toEqual([{ type: "term", data: "still here" }]);
  });

  it("does not talk in bytes here", async () => {
    const app = new Deployment();
    const worker = await app.worker();
    await app.say(worker, new ArrayBuffer(3));
    expect(worker.closed).toEqual([{ code: 1003, reason: "text expected" }]);
  });
});

describe("a socket that says it is closing", () => {
  it.each([
    [1000, 1000],
    [1001, 1001],
    [4001, 4001],
    // What stands for no code at all, or for a break, cannot be sent.
    [1005, 1000],
    [1006, 1000],
    [1015, 1000],
  ])("with %i is answered with %i, or it would go on waiting", async (said, answered) => {
    const app = new Deployment();
    const browser = await app.browser();
    await app.hangUp(browser, "close", said);
    expect(browser.closed).toEqual([{ code: answered, reason: "" }]);
  });
});

describe("a plain terminal", () => {
  it("is shown the screen and what follows, and types without asking", async () => {
    const app = new Deployment();
    const worker = await app.worker();
    await app.say(worker, { type: "snapshot", screen: "$ ls", ts: 1 });
    const raw = await app.connect("/ws/raw/s1/term", { token: WORKER_TOKEN });
    expect(raw.sent.splice(0)).toEqual(["$ ls"]);
    worker.take();
    await app.say(worker, "file\r\n");
    await app.say(worker, { type: "snapshot", screen: "$ ", ts: 2 });
    await app.say(worker, { type: "analysis", formatted: "a prompt", ts: 2 });
    expect(raw.sent).toEqual(["file\r\n", "$ "]);
    await app.say(raw, "\u00e9 pwd\r");
    await app.say(raw, new Uint8Array([0x1b, 0xe9]).buffer);
    expect(worker.take()).toEqual([
      { type: "term", data: "\u00e9 pwd\r" },
      { type: "term", data: "\u001b\u00e9" },
    ]);
  });

  it("is hung up on when it says too much at once", async () => {
    const app = new Deployment("s1", { MAX_WS_MESSAGE_BYTES: "1024" });
    const worker = await app.worker();
    const raw = await app.connect("/ws/raw/s1/term", { token: WORKER_TOKEN });
    worker.take();
    await app.say(raw, "\u00e9".repeat(512));
    expect(worker.take()).toHaveLength(1);
    await app.say(raw, "\u00e9".repeat(513));
    expect(raw.closed).toEqual([{ code: 1009, reason: "message too large" }]);
    expect(worker.take()).toEqual([]);
    raw.readyState = 1;
    await app.say(raw, new ArrayBuffer(1025));
    expect(raw.closed).toHaveLength(2);
  });

  it("is forgotten once it is gone", async () => {
    const app = new Deployment();
    const worker = await app.worker();
    const raw = await app.connect("/ws/raw/s1/term", { token: WORKER_TOKEN });
    await app.hangUp(raw);
    await app.say(worker, "x");
    expect(raw.sent).toEqual([]);
    const broken = await app.connect("/ws/raw/s1/term", { token: WORKER_TOKEN });
    broken.broken = true;
    await app.say(worker, "y");
    broken.broken = false;
    await app.say(worker, "z");
    expect(broken.sent).toEqual([]);
  });
});

describe("after hibernation", () => {
  it("goes on with everybody who is still connected", async () => {
    const app = new Deployment();
    await app.worker();
    await app.browser("admin");
    await app.browser("viewer");
    await app.connect("/ws/raw/s1/term", { token: WORKER_TOKEN });
    await app.say(app.ctx.sockets[1] as FakeSocket, { type: "hijack_request" });
    for (const socket of app.ctx.sockets) {
      socket.sent.length = 0;
    }

    const [worker, admin, viewer, raw] = app.evict() as [FakeSocket, FakeSocket, FakeSocket, FakeSocket];
    await app.say(worker, "out");
    expect(admin.take()).toEqual([{ type: "term", data: "out" }]);
    expect(viewer.take()).toEqual([{ type: "term", data: "out" }]);
    expect(raw.sent).toEqual(["out"]);
    await app.say(admin, "in");
    expect(worker.take()).toEqual([{ type: "term", data: "in" }]);
    await app.say(viewer, "in");
    expect(viewer.take()).toEqual([{ type: "error", message: "not_owner" }]);
    await app.say(admin, { type: "ping" });
    expect(admin.take()[0]).toMatchObject({ type: "heartbeat", runtime_activation_seq: 2 });

    const late = await app.browser("viewer");
    expect(late.take()[0]).toMatchObject({ type: "hello", worker_online: true });
  });

  it("goes on without the name of the object, which its storage knows", async () => {
    const app = new Deployment(null);
    const worker = await app.worker();
    const browser = await app.browser();
    browser.take();
    const [workerNow, browserNow] = app.evict() as [FakeSocket, FakeSocket];
    expect(worker.closed).toEqual([]);
    await app.ring();
    await app.say(workerNow, "out");
    expect(browserNow.take()).toEqual([{ type: "term", data: "out" }]);
  });

  it("does not listen to a worker of which nothing is known", async () => {
    const app = new Deployment();
    await app.worker();
    app.ctx.db.exec("DELETE FROM session_state");
    const [worker] = app.evict() as [FakeSocket];
    await app.say(worker, "who am I");
    expect(worker.closed).toEqual([{ code: 1008, reason: "stale worker generation" }]);
  });

  it("does not listen to a worker that was replaced", async () => {
    const app = new Deployment();
    const old = await app.worker();
    await app.worker();
    old.readyState = 1;
    const [oldNow] = app.evict() as [FakeSocket];
    const browser = await app.browser();
    browser.take();
    await app.say(oldNow, "late");
    expect(browser.take()).toEqual([]);
    expect(oldNow.closed).toHaveLength(2);
    expect(oldNow.closed.at(-1)).toEqual({ code: 4409, reason: "another connection of this worker took over" });
  });

  it("does not give a browser a hijack that has gone to somebody else", async () => {
    const app = new Deployment();
    await app.worker();
    const browser = await app.browser();
    await app.say(browser, { type: "hijack_request" });
    app.ctx.db.exec("UPDATE session_state SET owner = 'somebody'");
    const [, browserNow] = app.evict() as [FakeSocket, FakeSocket];
    browserNow.take();
    await app.say(browserNow, "in");
    expect(browserNow.take()).toEqual([{ type: "error", message: "not_owner" }]);
  });

  it("hangs up on whoever is still in a deleted session", async () => {
    const app = new Deployment();
    await app.worker();
    const browser = await app.browser();
    app.ctx.db.exec("UPDATE session_state SET deleted_at = 1");
    const [workerNow, browserNow] = app.evict() as [FakeSocket, FakeSocket];
    browser.take();
    await app.say(workerNow, "out");
    await app.say(browserNow, "in");
    expect(workerNow.closed).toEqual([{ code: 1001, reason: "session deleted" }]);
    expect(browserNow.closed).toEqual([{ code: 1001, reason: "session deleted" }]);
    expect(browserNow.take()).toEqual([]);
    await app.ring();
    expect(app.ctx.alarmAt).toBeUndefined();
  });
});

describe("a request that names no session", () => {
  it("is asked who it is from, and finds nothing", async () => {
    const app = new Deployment(null);
    expect((await app.ask("/elsewhere")).status).toBe(401);
    expect((await app.ask("/elsewhere", { token: await tokenFor("root", ["admin"]) })).status).toBe(404);
  });
});

describe("the alarm", () => {
  it("does nothing for a session that is deleted", async () => {
    const app = new Deployment();
    const admin = { token: await tokenFor("root", ["admin"]) };
    await app.worker();
    expect((await app.ask("/worker/s1/hijack/acquire", { ...admin, method: "POST" })).status).toBe(200);
    expect((await app.ask("/api/sessions/s1", { ...admin, method: "DELETE" })).status).toBe(200);
    app.kv.entries.clear();
    app.ctx.alarmAt = undefined;
    later(30);
    await app.ring();
    expect(app.kv.entries.size).toBe(0);
    expect(app.ctx.alarmAt).toBeUndefined();
  });

  it("ends a lease that nobody extended", async () => {
    const app = new Deployment();
    const worker = await app.worker();
    const browser = await app.browser();
    await app.say(browser, { type: "hijack_request" });
    worker.take();
    browser.take();
    later(59);
    await app.ring();
    expect(worker.take()).toEqual([]);
    expect(app.ctx.alarmAt).toBe((START + 60) * 1000);
    later(1);
    await app.ring();
    expect(worker.take()).toMatchObject([{ type: "control", action: "resume", owner: "lease_expired" }]);
    expect(browser.take()).toMatchObject([{ type: "hijack_state", hijacked: false }]);
    expect(app.ctx.alarmAt).toBe((START + 60 + KV_REFRESH_S) * 1000);
  });

  it("ends it in a runtime that was started for it", async () => {
    const app = new Deployment();
    await app.worker();
    const browser = await app.browser();
    await app.say(browser, { type: "hijack_request" });
    later(60);
    const [worker, browserNow] = app.evict() as [FakeSocket, FakeSocket];
    worker.take();
    browserNow.take();
    await app.ring();
    expect(worker.take()).toMatchObject([{ action: "resume", owner: "lease_expired" }]);
    expect(browserNow.take()).toMatchObject([{ type: "hijack_state", hijacked: false }]);
  });

  it("does not write what it assumes over what the registry has", async () => {
    const app = new Deployment();
    app.register({ visibility: "private", owner: "user-1" });
    app.kv.broken = true;
    await app.worker();
    app.kv.broken = false;
    await app.browser();
    expect(app.kv.session("s1")).toEqual({ session_id: "s1", visibility: "private", owner: "user-1" });
    later(KV_REFRESH_S);
    await app.ring();
    expect(app.kv.session("s1")).toMatchObject({ connected: true, visibility: "private", owner: "user-1" });
  });

  it("says that a worker is gone when that could not be written at once", async () => {
    const app = new Deployment();
    const worker = await app.worker();
    app.kv.broken = true;
    app.ctx.alarmAt = undefined;
    await app.hangUp(worker);
    expect(app.ctx.alarmAt).toBe((START + KV_REFRESH_S) * 1000);
    later(KV_REFRESH_S);
    await app.ring();
    expect(app.ctx.alarmAt).toBe((START + 2 * KV_REFRESH_S) * 1000);
    app.kv.broken = false;
    expect(app.kv.session("s1")).toMatchObject({ connected: true });
    await app.ring();
    expect(app.kv.session("s1")).toMatchObject({ connected: false });
    expect(app.ctx.alarmAt).toBeUndefined();
  });

  it("writes nothing over an entry from before the tokens were changed", async () => {
    const app = new Deployment();
    await app.worker();
    app.ctx.db.exec(
      `INSERT INTO tunnel_invite_state(worker_id, entry_json, updated_at) VALUES('s1', '{"_credentials_at":5}', 0)`,
    );
    app.evict();
    app.register({ credentials_at: 4 });
    const before = app.kv.session("s1");
    await app.ring();
    expect(app.kv.session("s1")).toEqual(before);
    app.register({ credentials_at: 5 });
    await app.ring();
    expect(app.kv.session("s1")).toMatchObject({ connected: true, credentials_at: 5 });
  });

  it("keeps the registry's entry of a session that has a worker", async () => {
    const app = new Deployment();
    const worker = await app.worker();
    app.kv.entries.clear();
    later(KV_REFRESH_S);
    await app.ring();
    expect(app.kv.session("s1")).toMatchObject({ connected: true });
    await app.hangUp(worker);
    app.kv.entries.clear();
    await app.ring();
    expect(app.kv.entries.size).toBe(0);
    expect(app.ctx.alarmAt).toBeUndefined();
  });
});
