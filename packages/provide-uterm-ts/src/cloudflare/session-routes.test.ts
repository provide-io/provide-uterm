//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hashToken } from "../serverauth/token-hash.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { type Asked, Deployment, stubWorkerd, tokenFor, WORKER_TOKEN } from "../testing/cf-session.ts";

const START = 1_800_000_000;

beforeEach(async () => {
  await stubWorkerd();
  // Not `setImmediate`, for waiting until a signature has been checked.
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance", "setTimeout"] });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const ENTRY = {
  display_name: "one",
  owner: "ann",
  tenant_id: null,
  visibility: "private",
  tags: ["x"],
  created_at: 5,
  connector_type: "ssh",
};

const STATUS = {
  session_id: "s1",
  display_name: "one",
  created_at: 5,
  connector_type: "ssh",
  lifecycle_state: "stopped",
  input_mode: "hijack",
  connected: false,
  auto_start: false,
  tags: ["x"],
  recording_enabled: true,
  recording_available: false,
  owner: "ann",
  tenant_id: null,
  visibility: "private",
  last_error: null,
  hijacked: false,
};

type Answer = [number, Record<string, unknown>];

/** Ask for something of the session as somebody. */
async function as(
  app: Deployment,
  who: string,
  method: string,
  path: string,
  body?: unknown,
  more: Asked = {},
): Promise<Answer> {
  const [subject, role] = who.split("/") as [string, string];
  const response = await app.ask(`/api/sessions/s1${path}`, {
    method,
    token: await tokenFor(subject, [role]),
    body,
    ...more,
  });
  return [response.status, (await response.json()) as Record<string, unknown>];
}

/** Ann's private session. She is no admin. */
function session(entry: Record<string, unknown> = {}): Deployment {
  const app = new Deployment();
  app.register({ ...ENTRY, ...entry });
  return app;
}

const ANN = "ann/viewer";

/** The same with a worker and somebody who looks on. */
async function running(): Promise<{ app: Deployment; worker: FakeSocket; browser: FakeSocket }> {
  const app = session();
  const worker = await app.worker();
  const browser = await app.browser();
  worker.take();
  browser.take();
  return { app, worker, browser };
}

const READS = [
  "",
  "/snapshot",
  "/events",
  "/events/watch",
  "/events/stream",
  "/recording",
  "/recording/entries",
  "/recording/download",
];
const CHANGES = [
  ["PATCH", ""],
  ["DELETE", ""],
  ["POST", "/connect"],
  ["POST", "/disconnect"],
  ["POST", "/restart"],
  ["POST", "/clear"],
  ["POST", "/annotate"],
  ["POST", "/analyze"],
] as const;

describe("a session whose name is in another script", () => {
  it("is asked like any other", async () => {
    const app = new Deployment(null);
    app.register({ visibility: "public" }, "端末-1");
    await app.connect("/ws/worker/端末-1/term", { token: WORKER_TOKEN });
    const token = await tokenFor("root", ["admin"]);
    const response = await app.ask("/api/sessions/端末-1", { token });
    expect(await response.json()).toMatchObject({ session_id: "端末-1", connected: true });
    const open = { method: "POST", token, body: { input_mode: "open" } };
    expect((await app.ask("/worker/端末-1/input_mode", open)).status).toBe(200);
    expect((await app.ask("/api/sessions/端", { token })).status).toBe(404);
    const file = await app.ask("/api/sessions/端末-1/recording/download", { token });
    // In a header there is room for ASCII only.
    expect(file.headers.get("Content-Disposition")).toBe("attachment; filename*=UTF-8''%E7%AB%AF%E6%9C%AB-1.jsonl");
  });
});

describe("who may ask", () => {
  it.each(READS)("GET %s is for whoever may see the session", async (path) => {
    const status = async (app: Deployment, who: string): Promise<number> => {
      const [subject, role] = who.split("/") as [string, string];
      return (await app.ask(`/api/sessions/s1${path}`, { token: await tokenFor(subject, [role]) })).status;
    };
    const own = session();
    expect(await status(own, ANN)).toBe(200);
    expect(await status(own, "root/admin")).toBe(200);
    expect(await status(own, "bob/operator")).toBe(403);
    expect((await own.ask(`/api/sessions/s1${path}`)).status).toBe(401);
    const shown = session({ visibility: "operator" });
    expect(await status(shown, "bob/operator")).toBe(200);
    expect(await status(shown, "bob/viewer")).toBe(403);
    expect(await status(session({ visibility: "public" }), "bob/viewer")).toBe(200);
  });

  it.each(CHANGES)("%s %s is for its owner and for admins", async (method, path) => {
    const app = session({ visibility: "public" });
    const refusal = [403, { error: "owner or admin role required" }];
    expect(await as(app, "bob/operator", method, path)).toEqual(refusal);
    expect((await as(app, ANN, method, path))[0]).not.toBe(403);
    expect((await as(session(), "root/admin", method, path))[0]).not.toBe(403);
    expect(await as(session(), "bob/operator", method, path)).toEqual([403, { error: "forbidden" }]);
    const headers = { "Sec-Fetch-Site": "cross-site" };
    expect(await as(session(), ANN, method, path, {}, { headers })).toEqual([403, { error: "cross_site_blocked" }]);
  });

  it.each(CHANGES)("%s %s goes by who somebody is, and not by a link they hold", async (method, path) => {
    const links = { share_token_hash: hashToken("look"), control_token_hash: hashToken("drive") };
    const holding = (link: string) => ({ headers: { Cookie: `uterm_tunnel_s1=${link}` } });
    for (const link of ["look", "drive"]) {
      expect((await as(session(links), ANN, method, path, {}, holding(link)))[0]).not.toBe(403);
      expect((await as(session(links), "root/admin", method, path, {}, holding(link)))[0]).not.toBe(403);
      const refusal = [403, { error: "owner or admin role required" }];
      expect(await as(session(links), "bob/operator", method, path, {}, holding(link))).toEqual(refusal);
      const { status } = await session(links).ask(`/api/sessions/s1${path}`, { method, ...holding(link) });
      expect(status).toBe(403);
    }
  });

  it("does not read from what a page of another site shows", async () => {
    expect((await as(session(), ANN, "GET", "", undefined, { headers: { "Sec-Fetch-Site": "cross-site" } }))[0]).toBe(
      200,
    );
  });
});

describe("what is not there", () => {
  it.each(["/api/sessions/s2", "/api/sessions", "/api/sessions/s1/elsewhere", "/api/elsewhere"])(
    "is %s",
    async (path) => {
      const token = await tokenFor("root", ["admin"]);
      const response = await session().ask(path, { token });
      expect(response.status).toBe(404);
      expect(await response.json()).toEqual({ error: "not_found", path });
    },
  );

  it("is a way to ask that there is not", async () => {
    expect((await as(session(), ANN, "PUT", "/snapshot"))[0]).toBe(404);
  });
});

describe("the status", () => {
  it("is what the session is and how it is", async () => {
    const app = session();
    expect(await as(app, ANN, "GET", "")).toEqual([200, STATUS]);
    const worker = await app.worker();
    const status = { ...STATUS, lifecycle_state: "running", connected: true, recording_available: true };
    expect(await as(app, ANN, "GET", "")).toEqual([200, status]);
    app.evict();
    expect(await as(app, ANN, "GET", "")).toEqual([200, status]);
    const token = await tokenFor("root", ["admin"]);
    await app.ask("/worker/s1/hijack/acquire", { method: "POST", token });
    expect((await as(app, ANN, "GET", ""))[1]).toMatchObject({ hijacked: true });
    await app.hangUp(app.ctx.sockets.at(-1) ?? worker, "error");
    expect((await as(app, ANN, "GET", ""))[1]).toMatchObject({ lifecycle_state: "error", connected: false });
  });

  it("is made up for a session that nobody described, which is an admin's only", async () => {
    const app = new Deployment();
    app.kv.entries.clear();
    // Which the worker does not do either.
    await app.worker();
    await app.hangUp((await app.browser()) as FakeSocket);
    for (const who of ["bob/viewer", "bob/operator"]) {
      expect(await as(app, who, "GET", "")).toEqual([404, { error: "not_found", path: "/api/sessions/s1" }]);
    }
    const [status, said] = await as(app, "root/admin", "GET", "");
    expect([status, said]).toEqual([
      200,
      {
        ...STATUS,
        display_name: "s1",
        created_at: 0,
        connector_type: "unknown",
        tags: [],
        owner: null,
        tenant_id: null,
        visibility: "private",
        connected: true,
        lifecycle_state: "running",
        recording_available: true,
      },
    ]);
    expect(app.ctx.rows("session_meta")).toBe(0);
  });
});

describe("a session that the Python Worker wrote down", () => {
  it("has the names that are missing made up", async () => {
    const app = new Deployment();
    app.ctx.db.exec("INSERT INTO session_meta(worker_id) VALUES ('s1')");
    app.evict();
    expect((await as(app, "root/admin", "GET", ""))[1]).toMatchObject({
      display_name: "s1",
      created_at: 0,
      connector_type: "unknown",
      tags: [],
      visibility: "public",
    });
    app.ctx.db.exec("UPDATE session_meta SET connector_type = ''");
    app.evict();
    expect((await as(app, "root/admin", "GET", ""))[1]).toMatchObject({ connector_type: "unknown" });
  });
});

describe("what goes wrong inside", () => {
  it("is not answered here", async () => {
    const app = session();
    app.ctx.db.exec("DROP TABLE session_events");
    await expect(as(app, ANN, "GET", "/events")).rejects.toThrow("no such table");
  });
});

describe("a change of what the session is", () => {
  it("is kept, and shown in the registry", async () => {
    const app = session({ worker_token_hash: "h" });
    const [status, said] = await as(app, ANN, "PATCH", "", {
      display_name: " two ",
      tags: ["a", "b"],
      visibility: "operator",
    });
    const changed = { display_name: "two", tags: ["a", "b"], visibility: "operator" };
    expect([status, said]).toEqual([200, { ...STATUS, ...changed }]);
    expect(app.kv.session("s1")).toMatchObject({ ...changed, owner: "ann", worker_token_hash: "h", connected: false });
    app.evict();
    expect((await as(app, ANN, "GET", ""))[1]).toMatchObject(changed);
    expect((await as(app, ANN, "PATCH", "", { tags: [] }))[1]).toMatchObject({ ...changed, tags: [] });
  });

  it("leaves in the registry that a worker is there", async () => {
    const { app } = await running();
    await as(app, ANN, "PATCH", "", { display_name: "two" });
    expect(app.kv.session("s1")).toMatchObject({ display_name: "two", connected: true, recording_available: true });
  });

  it.each([
    [{}, { error: "unsupported session update fields", fields: [] }],
    [
      { owner: "bob", auto_start: true, tags: [] },
      { error: "unsupported session update fields", fields: ["auto_start", "owner"] },
    ],
    [{ display_name: " " }, { error: "display_name must be a non-empty string" }],
    [{ display_name: 5 }, { error: "display_name must be a non-empty string" }],
    [{ tags: "x" }, { error: "tags must be a list of strings" }],
    [{ tags: ["x", 1] }, { error: "tags must be a list of strings" }],
    [{ visibility: "everyone" }, { error: "visibility must be public, operator, or private" }],
    [{ display_name: "two", visibility: null }, { error: "visibility must be public, operator, or private" }],
  ])("is not %o", async (body, refusal) => {
    const app = session();
    expect(await as(app, ANN, "PATCH", "", body)).toEqual([422, refusal]);
    expect((await as(app, ANN, "GET", ""))[1]).toEqual(STATUS);
  });

  it.each(["public", "operator", "private"])("makes a session %s", async (visibility) => {
    expect(await as(session(), ANN, "PATCH", "", { visibility })).toMatchObject([200, { visibility }]);
  });

  it("makes a description of what an admin says, which is private if they do not say", async () => {
    const app = new Deployment();
    app.kv.entries.clear();
    expect((await as(app, "root/admin", "PATCH", "", { tags: ["x"] }))[1]).toMatchObject({
      visibility: "private",
      tags: ["x"],
    });
    expect(app.kv.session("s1")).toMatchObject({ visibility: "private", owner: null });
    app.evict();
    expect((await as(app, "bob/operator", "GET", ""))[0]).toBe(403);
    expect((await as(app, "root/admin", "PATCH", "", { visibility: "public" }))[0]).toBe(200);
    expect((await as(app, "bob/viewer", "GET", ""))[0]).toBe(200);
  });

  it("is not made to what is only assumed", async () => {
    const app = session();
    app.kv.broken = true;
    expect(await as(app, "root/admin", "PATCH", "", { display_name: "two" })).toEqual([
      503,
      { error: "registry_unavailable" },
    ]);
    expect(app.ctx.rows("session_meta")).toBe(0);
  });
});

describe("the end of a session", () => {
  it("is for everybody, and for good", async () => {
    const { app, worker, browser } = await running();
    await app.say(browser, { type: "hijack_request" });
    await app.say(worker, { type: "snapshot", screen: "secret", ts: 1 });
    expect(app.ctx.rows("resume_tokens")).toBe(1);
    expect(await as(app, ANN, "DELETE", "")).toEqual([200, { ok: true, session_id: "s1", deleted: true }]);
    expect(app.ctx.rows("resume_tokens")).toBe(0);
    for (const socket of [worker, browser]) {
      expect(socket.closed).toEqual([{ code: 1001, reason: "session deleted" }]);
    }
    expect((await as(app, ANN, "GET", ""))[0]).toBe(404);
    expect((await as(app, "root/admin", "DELETE", ""))[0]).toBe(404);

    // The Worker takes the entry away, and nothing brings it back.
    app.kv.entries.clear();
    worker.take();
    await app.hangUp(worker);
    await app.hangUp(browser);
    await app.ring();
    expect(app.kv.entries.size).toBe(0);
    expect(app.ctx.alarmAt).toBeUndefined();
    expect(browser.closed.length + worker.closed.length).toBe(4);
    app.evict();
    await app.ring();
    expect(app.kv.entries.size).toBe(0);
    expect((await as(app, "root/admin", "GET", ""))[0]).toBe(404);
    const { last_snapshot_json: screen } =
      app.ctx.db.prepare("SELECT last_snapshot_json FROM session_state").get() ?? {};
    expect(screen).toBeNull();
  });

  it("is not undone by an alarm that was on its way", async () => {
    const app = new Deployment();
    const worker = await app.worker();
    app.kv.entries.clear();
    vi.advanceTimersByTime(60_000);
    const { kv } = app;
    const read = kv.get.bind(kv);
    let answer: (entry: null) => void = () => undefined;
    vi.spyOn(kv, "get")
      .mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)))
      .mockImplementation(read);
    const alarm = app.runtime.alarm();
    await Promise.resolve();
    const deleted = as(app, "root/admin", "DELETE", "");
    await vi.waitFor(() => expect(worker.closed).toHaveLength(1));
    answer(null);
    await alarm;
    expect((await deleted)[0]).toBe(200);
    expect(kv.entries.size).toBe(0);
  });

  it("is not undone by who was being let in meanwhile", async () => {
    const app = session();
    await app.worker();
    const token = await tokenFor("ann", ["viewer"]);
    // Between knowing who somebody is and what they may do here.
    const verify = crypto.subtle.verify.bind(crypto.subtle);
    vi.spyOn(crypto.subtle, "verify")
      .mockImplementationOnce(verify)
      .mockImplementationOnce(async (...signed: Parameters<typeof verify>) => {
        expect((await as(app, ANN, "DELETE", ""))[0]).toBe(200);
        return await verify(...signed);
      })
      .mockImplementation(verify);
    expect((await app.upgrade("/ws/browser/s1/term", { token })).status).toBe(404);
    expect(app.ctx.sockets).toHaveLength(1);
    expect(app.ctx.rows("resume_tokens")).toBe(0);
  });

  it("comes over sockets that nobody told, too", async () => {
    const { app, worker } = await running();
    await as(app, ANN, "DELETE", "");
    worker.readyState = 1;
    app.evict();
    const [left] = app.ctx.sockets as [FakeSocket];
    await app.hangUp(left);
    expect(app.kv.session("s1")).toMatchObject({ connected: true });
    expect(app.ctx.rows("session_events")).toBe(0);
  });
});

describe("the worker's coming and going", () => {
  it("is not brought about by asking for a connection", async () => {
    expect(await as(session(), ANN, "POST", "/connect")).toEqual([409, { error: "no_worker" }]);
    const { app } = await running();
    expect(await as(app, ANN, "POST", "/connect")).toEqual([
      200,
      { ...STATUS, lifecycle_state: "running", connected: true, recording_available: true },
    ]);
  });

  it("ends when it is sent away, and the session stays in the registry", async () => {
    const { app, worker, browser } = await running();
    app.register({ ...ENTRY, connected: true, worker_token_hash: "h" });
    const stopped = { ...STATUS, recording_available: true };
    expect(await as(app, ANN, "POST", "/disconnect")).toEqual([200, stopped]);
    expect(worker.closed).toEqual([{ code: 1001, reason: "disconnect requested" }]);
    expect(browser.takeTypes()).toEqual(["worker_disconnected"]);
    const entry = { connected: false, lifecycle_state: "stopped", worker_token_hash: "h" };
    expect(app.kv.session("s1")).toMatchObject(entry);
    await app.hangUp(worker);
    expect(app.kv.session("s1")).toMatchObject(entry);
    expect(await as(app, ANN, "POST", "/disconnect")).toEqual([200, stopped]);
  });

  it("is written down once as gone, whether or not it was there", async () => {
    const { app } = await running();
    app.register({ ...ENTRY, connected: true });
    const write = vi.spyOn(app.kv, "put");
    const update = vi.spyOn(app.kv, "get");
    await as(app, ANN, "POST", "/disconnect");
    expect([write.mock.calls.length, update.mock.calls.length]).toEqual([1, 1]);
    // It left without a word that was written.
    app.register({ ...ENTRY, connected: true });
    await as(app, ANN, "POST", "/disconnect");
    expect(app.kv.session("s1")).toMatchObject({ connected: false, lifecycle_state: "stopped" });
  });

  it("starts anew when it is asked to restart", async () => {
    const { app, worker } = await running();
    app.register({ ...ENTRY, connected: true, worker_token_hash: "h" });
    await app.say(worker, { type: "snapshot", screen: "old", ts: 1 });
    expect(await as(app, ANN, "POST", "/restart")).toEqual([
      200,
      { ...STATUS, recording_available: true, restarted: true },
    ]);
    expect(worker.closed).toEqual([{ code: 1001, reason: "restart requested" }]);
    expect(app.kv.session("s1")).toMatchObject({ connected: false, worker_token_hash: "h" });
    expect((await as(app, ANN, "GET", "/snapshot"))[1]).toMatchObject({ snapshot: null });
    expect((await as(app, ANN, "POST", "/restart"))[0]).toBe(200);
  });
});

describe("the mode", () => {
  it("is for admins to set", async () => {
    const app = session();
    expect(await as(app, ANN, "POST", "/mode", { input_mode: "open" })).toEqual([
      403,
      { error: "admin role required" },
    ]);
    expect(await as(app, "root/admin", "POST", "/mode", { input_mode: "open" })).toEqual([
      200,
      { ok: true, input_mode: "open", worker_id: "s1" },
    ]);
    expect((await as(app, "root/admin", "POST", "/mode", {}))[0]).toBe(400);
    expect((await as(app, ANN, "GET", ""))[1]).toMatchObject({ input_mode: "open" });
  });
});

describe("the screen", () => {
  it("is shown, also by the next runtime", async () => {
    const { app, worker } = await running();
    expect(await as(app, ANN, "GET", "/snapshot")).toEqual([
      200,
      { session_id: "s1", snapshot: null, prompt_detected: null, prompt_id: null },
    ]);
    await app.say(worker, { type: "snapshot", screen: "$ ", ts: 1 });
    app.evict();
    expect(await as(app, ANN, "GET", "/snapshot")).toEqual([
      200,
      {
        session_id: "s1",
        snapshot: { type: "snapshot", screen: "$ ", ts: 1 },
        prompt_detected: null,
        prompt_id: null,
      },
    ]);
  });

  it("is asked for again once it is cleared, and gone until then", async () => {
    const { app, worker } = await running();
    await app.say(worker, { type: "snapshot", screen: "$ ", ts: 1 });
    expect((await as(app, ANN, "POST", "/clear"))[1]).toMatchObject({ session_id: "s1", connected: true });
    expect(worker.take()).toMatchObject([{ type: "snapshot_req" }]);
    expect((await as(app, ANN, "GET", "/snapshot"))[1]).toMatchObject({ snapshot: null });
    app.evict();
    expect((await as(app, ANN, "GET", "/snapshot"))[1]).toMatchObject({ snapshot: null });
    expect((await as(session(), ANN, "POST", "/clear"))[0]).toBe(200);
  });
});

describe("an analysis", () => {
  /** Wait, without moving the clock, until a socket was sent something. */
  async function heard(socket: FakeSocket): Promise<void> {
    while (socket.sent.length === 0) {
      await new Promise((resolve) => setImmediate(resolve));
    }
  }

  it("is what the worker answers, and not what it said before", async () => {
    const { app, worker } = await running();
    await app.say(worker, { type: "analysis", formatted: "old" });
    const asked = as(app, ANN, "POST", "/analyze");
    await heard(worker);
    expect(worker.take()).toEqual([{ type: "analyze_req", req_id: expect.any(String), ts: START }]);
    await app.say(worker, { type: "analysis", formatted: "" });
    await vi.advanceTimersByTimeAsync(400);
    await app.say(worker, { type: "analysis", formatted: "new" });
    await vi.advanceTimersByTimeAsync(200);
    expect(await asked).toEqual([200, { ok: true, analysis: "new", worker_id: "s1" }]);
  });

  it("is waited for no longer than five seconds", async () => {
    const { app, worker } = await running();
    const asked = as(app, ANN, "POST", "/analyze");
    let answered = false;
    void asked.then(() => {
      answered = true;
    });
    await heard(worker);
    await vi.advanceTimersByTimeAsync(4900);
    expect(answered).toBe(false);
    await vi.advanceTimersByTimeAsync(100);
    expect(await asked).toEqual([200, { ok: true, analysis: null, worker_id: "s1" }]);
  });

  it("needs a worker", async () => {
    expect(await as(session(), ANN, "POST", "/analyze")).toEqual([409, { error: "no_worker" }]);
  });
});

describe("a note", () => {
  it("is recorded and shown, without what is secret in it", async () => {
    const { app, browser } = await running();
    const note = { label: " token=abcdefghijkl ", description: "password: hunter2hunter2", severity: "high" };
    expect(await as(app, ANN, "POST", "/annotate", note)).toEqual([200, { ts: START, seq: 2 }]);
    const [shown] = browser.take();
    expect(shown).toMatchObject({ type: "annotation", severity: "high", ts: START });
    expect(JSON.stringify(shown)).not.toMatch(/abcdefghijkl|hunter2/);
    const [, page] = await as(app, ANN, "GET", "/events?after_seq=1");
    expect(page.events).toEqual([{ seq: 2, ts: START, type: "annotation", data: shown }]);
  });

  it("describes what it is about", async () => {
    const { app, browser } = await running();
    await as(app, ANN, "POST", "/annotate", { label: "here", description: "the build broke" });
    expect(browser.take()).toMatchObject([{ label: "here", description: "the build broke" }]);
  });

  it("takes what is no text for what it says", async () => {
    const { app, browser } = await running();
    await as(app, ANN, "POST", "/annotate", { label: 0, description: false, severity: null });
    expect(browser.take()).toMatchObject([{ label: "0", description: "False", severity: "info" }]);
  });

  it("says as little as a label", async () => {
    const { app, browser } = await running();
    await as(app, ANN, "POST", "/annotate", { label: "here" });
    expect(browser.take()).toEqual([
      { type: "annotation", label: "here", description: "", severity: "info", ts: START },
    ]);
  });

  it.each([
    [{}, "label is required"],
    [{ label: " \n" }, "label is required"],
    [{ label: null }, "label is required"],
    [{ label: "x", severity: "mild" }, "invalid severity: mild"],
    [{ label: "x", severity: 0 }, "invalid severity: 0"],
  ])("is not %o", async (body, error) => {
    const { app } = await running();
    expect(await as(app, ANN, "POST", "/annotate", body)).toEqual([400, { error }]);
    expect(app.ctx.rows("session_events")).toBe(1);
  });
});
