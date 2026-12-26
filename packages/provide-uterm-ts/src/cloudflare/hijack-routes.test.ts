//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hashToken } from "../serverauth/token-hash.ts";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { type Asked, Deployment, ORIGIN, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { MAX_BODY_BYTES } from "./index.ts";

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

const typed = (data: string) => ({ type: "term", data });

/** Somebody who asks a session for things. */
class Caller {
  readonly #app: Deployment;
  readonly #token: string;

  constructor(app: Deployment, token: string) {
    this.#app = app;
    this.#token = token;
  }

  async ask(
    method: string,
    path: string,
    body?: unknown,
    more: Asked = {},
  ): Promise<[number, Record<string, unknown>]> {
    const response = await this.#app.ask(`/worker/s1/${path}`, { method, token: this.#token, body, ...more });
    return [response.status, (await response.json()) as Record<string, unknown>];
  }

  async post(path: string, body?: unknown, more: Asked = {}): Promise<[number, Record<string, unknown>]> {
    return await this.ask("POST", path, body, more);
  }

  /** Take the hijack. @returns Its id. */
  async acquire(body: Record<string, unknown> = {}): Promise<string> {
    const [status, said] = await this.post("hijack/acquire", body);
    expect(status).toBe(200);
    return said.hijack_id as string;
  }
}

/** A session with a worker, a browser that looks on, and two admins. */
async function session(): Promise<{
  app: Deployment;
  worker: FakeSocket;
  browser: FakeSocket;
  ann: Caller;
  bob: Caller;
}> {
  const app = new Deployment();
  app.register({ owner: "ann", visibility: "public" });
  const worker = await app.worker();
  const browser = await app.browser("viewer");
  worker.take();
  browser.take();
  return {
    app,
    worker,
    browser,
    ann: new Caller(app, await tokenFor("ann", ["admin"])),
    bob: new Caller(app, await tokenFor("bob", ["admin"])),
  };
}

const NOWHERE = "00000000-0000-0000-0000-000000000000";

describe("whoever is no admin", () => {
  it.each([
    ["POST", "hijack/acquire"],
    ["POST", `hijack/${NOWHERE}/heartbeat`],
    ["POST", `hijack/${NOWHERE}/release`],
    ["POST", `hijack/${NOWHERE}/step`],
    ["POST", `hijack/${NOWHERE}/send`],
    ["GET", `hijack/${NOWHERE}/snapshot`],
    ["GET", `hijack/${NOWHERE}/events`],
  ])("is refused %s %s", async (method, path) => {
    const { app, worker } = await session();
    // Even whose session it is.
    for (const [subject, role] of [
      ["ann", "operator"],
      ["carl", "operator"],
    ] as const) {
      const caller = new Caller(app, await tokenFor(subject, [role]));
      expect(await caller.ask(method, path)).toEqual([403, { error: "admin role required" }]);
    }
    expect((await app.ask(`/worker/s1/${path}`, { method })).status).toBe(401);
    expect(worker.sent).toEqual([]);
  });
});

describe("a request that a page of another site made", () => {
  it.each([{ "Sec-Fetch-Site": "cross-site" }, { Origin: "https://evil.example.test" }])(
    "changes nothing: %o",
    async (headers) => {
      const { ann, worker } = await session();
      expect(await ann.post("hijack/acquire", {}, { headers })).toEqual([403, { error: "cross_site_blocked" }]);
      expect(await ann.post("disconnect_worker", {}, { headers })).toEqual([403, { error: "cross_site_blocked" }]);
      expect(worker.sent).toEqual([]);
      expect(worker.closed).toEqual([]);
    },
  );

  it("is told who it is not before anything else", async () => {
    const { app } = await session();
    const headers = { "Sec-Fetch-Site": "cross-site" };
    expect((await app.ask("/worker/s1/hijack/acquire", { method: "POST", headers })).status).toBe(401);
  });

  it("is let through from the deployment's own", async () => {
    const { ann } = await session();
    expect((await ann.post("hijack/acquire", {}, { headers: { Origin: ORIGIN } }))[0]).toBe(200);
  });
});

describe("acquire", () => {
  it("pauses the worker, and tells the browsers", async () => {
    const { ann, app, worker, browser } = await session();
    const [status, said] = await ann.post("hijack/acquire", { owner: "ann's laptop", lease_s: 90 });
    expect([status, said]).toEqual([
      200,
      {
        ok: true,
        worker_id: "s1",
        hijack_id: expect.stringMatching(/^[0-9a-f-]{36}$/),
        lease_expires_at: START + 90,
        owner: "ann's laptop",
      },
    ]);
    expect(worker.take()).toEqual([
      { type: "control", action: "pause", owner: "ann's laptop", lease_s: 90, ts: START },
    ]);
    expect(browser.take()).toMatchObject([{ type: "hijack_state", hijacked: true, owner: "other" }]);
    expect(app.ctx.alarmAt).toBeLessThanOrEqual((START + 90) * 1000);
  });

  it.each([
    [{}, 60],
    [{ lease_s: 0 }, 1],
    [{ lease_s: 1.9 }, 1],
    [{ lease_s: "120" }, 120],
    [{ lease_s: 99_999 }, 3600],
  ])("takes a lease of %o for %i seconds", async (body, seconds) => {
    const { ann, worker } = await session();
    const [, said] = await ann.post("hijack/acquire", body);
    expect(said).toMatchObject({ lease_expires_at: START + seconds, owner: "operator" });
    expect(worker.take()).toMatchObject([{ owner: "operator", lease_s: seconds }]);
  });

  it.each([null, "soon", [], {}])("refuses a lease of %o", async (lease_s) => {
    const { ann, worker } = await session();
    expect(await ann.post("hijack/acquire", { lease_s })).toEqual([400, { error: "lease_s must be an integer" }]);
    expect(worker.sent).toEqual([]);
  });

  it("reads nothing of a body that is not sent as JSON, and refuses one that is too long", async () => {
    const { ann } = await session();
    const text = { headers: { "Content-Type": "text/plain" } };
    const [, said] = await ann.post("hijack/acquire", { owner: "x" }, text);
    expect(said.owner).toBe("operator");
    expect(await ann.post("hijack/acquire", { owner: "x".repeat(MAX_BODY_BYTES) })).toEqual([
      413,
      { error: "request body too large" },
    ]);
  });

  it("renews for the same caller, under another id, and pauses nobody twice", async () => {
    const { ann, worker } = await session();
    const first = await ann.acquire({ owner: "ann" });
    const second = await ann.acquire({ owner: "ann", lease_s: 5 });
    expect(second).not.toBe(first);
    expect(worker.take()).toHaveLength(1);
    expect((await ann.post(`hijack/${first}/heartbeat`))[0]).toBe(409);
    expect((await ann.post(`hijack/${second}/heartbeat`))[0]).toBe(200);
  });

  it("is refused while somebody else holds the hijack, whatever they call themselves", async () => {
    const { ann, bob, worker } = await session();
    const id = await ann.acquire();
    worker.take();
    expect(await bob.post("hijack/acquire", { owner: "bob" })).toEqual([409, { error: "already_hijacked" }]);
    expect(await bob.post("hijack/acquire")).toEqual([409, { error: "owner_mismatch" }]);
    expect(worker.sent).toEqual([]);
    expect((await ann.post(`hijack/${id}/heartbeat`))[0]).toBe(200);
  });

  it("does not take the place of a guest of the same name", async () => {
    const { app, ann } = await session();
    app.register({ owner: "ann", visibility: "public", control_token_hash: hashToken("drive") });
    vi.advanceTimersByTime(60_000);
    const guest: Asked = { method: "POST", headers: { Cookie: "uterm_tunnel_s1=drive" } };
    const response = await app.ask("/worker/s1/hijack/acquire", guest);
    const { hijack_id: id } = (await response.json()) as { hijack_id: string };
    expect(await ann.post("hijack/acquire")).toEqual([409, { error: "owner_mismatch" }]);
    // Nobody knows who a guest is, so what counts is the id.
    expect((await ann.post(`hijack/${id}/heartbeat`))[0]).toBe(200);
    expect((await app.ask(`/worker/s1/hijack/${id}/release`, guest)).status).toBe(200);
  });

  it("takes nothing without a worker, or from one that is gone", async () => {
    const { app, ann, worker, browser } = await session();
    worker.broken = true;
    expect(await ann.post("hijack/acquire")).toEqual([409, { error: "no_worker" }]);
    expect(app.ctx.db.prepare("SELECT hijack_id FROM session_state").get()).toEqual({ hijack_id: null });
    expect(await ann.post("hijack/acquire")).toEqual([409, { error: "no_worker" }]);
    expect(browser.take().filter(({ type }) => type === "hijack_state")).toEqual([]);
    await app.worker();
    await ann.acquire();
  });

  it("is not for a session that everybody types in", async () => {
    const { ann, worker } = await session();
    await ann.post("input_mode", { input_mode: "open" });
    expect(await ann.post("hijack/acquire")).toEqual([409, { error: "hijack_unavailable_in_open_mode" }]);
    expect(worker.sent).toEqual([]);
  });

  it("is still the caller's in the next runtime", async () => {
    const { app, ann, bob } = await session();
    const id = await ann.acquire();
    app.evict();
    expect(await bob.post(`hijack/${id}/heartbeat`)).toEqual([409, { error: "owner_mismatch" }]);
    expect((await ann.post(`hijack/${id}/release`))[0]).toBe(200);
    // And nobody's in the one after it was let go.
    app.evict();
    expect((await bob.post("hijack/acquire"))[0]).toBe(200);
  });
});

describe("whoever holds the hijack", () => {
  it("ends a lease that has run out by asking for more of it, and everybody is told", async () => {
    const { ann, app, browser, worker } = await session();
    const id = await ann.acquire({ lease_s: 10 });
    worker.take();
    browser.take();
    vi.advanceTimersByTime(10_000);
    const gone = [409, { error: "not_hijacked" }];
    expect(await ann.post(`hijack/${id}/heartbeat`)).toEqual(gone);
    expect(worker.take()).toMatchObject([{ action: "resume", owner: "lease_expired" }]);
    expect(browser.take()).toMatchObject([{ type: "hijack_state", hijacked: false }]);
    // Whoever asks again ends nothing, and neither does the alarm.
    expect(await ann.post(`hijack/${id}/heartbeat`)).toEqual(gone);
    await app.ring();
    expect([worker.take(), browser.take()]).toEqual([[], []]);
    app.evict();
    expect((await app.browser()).take()[1]).toMatchObject({ type: "hijack_state", hijacked: false });
  });

  it("extends the lease", async () => {
    const { ann, app, browser } = await session();
    const id = await ann.acquire({ lease_s: 10 });
    browser.take();
    vi.advanceTimersByTime(5000);
    expect(await ann.post(`hijack/${id}/heartbeat`, { lease_s: 30 })).toEqual([
      200,
      { ok: true, worker_id: "s1", hijack_id: id, lease_expires_at: START + 35 },
    ]);
    expect(browser.take()).toMatchObject([{ type: "hijack_state", lease_expires_at: START + 35 }]);
    expect(await ann.post(`hijack/${id}/heartbeat`, { lease_s: "?" })).toEqual([
      400,
      { error: "lease_s must be an integer" },
    ]);
    app.evict();
    vi.advanceTimersByTime(29_000);
    expect((await ann.post(`hijack/${id}/heartbeat`))[0]).toBe(200);
  });

  it("has the worker step", async () => {
    const { ann, worker } = await session();
    const id = await ann.acquire({ owner: "ann" });
    worker.take();
    expect(await ann.post(`hijack/${id}/step`)).toEqual([
      200,
      { ok: true, worker_id: "s1", hijack_id: id, lease_expires_at: START + 60 },
    ]);
    expect(worker.take()).toEqual([{ type: "control", action: "step", owner: "ann", lease_s: 0, ts: START }]);
    worker.broken = true;
    expect(await ann.post(`hijack/${id}/step`)).toEqual([409, { error: "no_worker" }]);
  });

  it("gives it up, once", async () => {
    const { ann, worker, browser } = await session();
    const id = await ann.acquire();
    worker.take();
    browser.take();
    expect(await ann.post(`hijack/${id}/release`)).toEqual([200, { ok: true, worker_id: "s1", hijack_id: id }]);
    expect(worker.take()).toEqual([{ type: "control", action: "resume", owner: "release", lease_s: 0, ts: START }]);
    expect(browser.take()).toMatchObject([{ type: "hijack_state", hijacked: false }]);
    expect(await ann.post(`hijack/${id}/release`)).toEqual([409, { error: "not_hijacked" }]);
  });

  it("is nobody else, though they know the id", async () => {
    const { ann, bob, worker } = await session();
    const id = await ann.acquire();
    worker.take();
    for (const path of ["heartbeat", "step"]) {
      expect(await bob.post(`hijack/${id}/${path}`)).toEqual([409, { error: "owner_mismatch" }]);
    }
    expect(await bob.post(`hijack/${id}/send`, { keys: "x" })).toEqual([409, { error: "owner_mismatch" }]);
    expect(worker.sent).toEqual([]);
    expect((await ann.post(`hijack/${id}/heartbeat`))[0]).toBe(200);
  });

  it("is let go by the session's owner and by any admin of the deployment, and not by a guest", async () => {
    const { app, ann, bob, worker } = await session();
    app.register({ owner: "ann", visibility: "public", control_token_hash: hashToken("drive") });
    vi.advanceTimersByTime(60_000);
    const id = await ann.acquire();
    worker.take();
    const path = `hijack/${id}/release`;
    const cookie = { headers: { Cookie: "uterm_tunnel_s1=drive" } };
    const refused = [403, { error: "not_lease_owner" }];
    // Also when he signed in, but is an admin by the link alone.
    const carl = new Caller(app, await tokenFor("carl", ["viewer"]));
    expect(await carl.post(path, undefined, cookie)).toEqual(refused);
    const guest = await app.ask(`/worker/s1/${path}`, { method: "POST", ...cookie });
    expect([guest.status, await guest.json()]).toEqual(refused);
    expect(worker.sent).toEqual([]);
    expect((await bob.post(path))[0]).toBe(200);
    expect(worker.take()).toMatchObject([{ action: "resume" }]);
    // What nobody is known to have taken goes by its id.
    const guests = await app.ask("/worker/s1/hijack/acquire", { method: "POST", ...cookie });
    const { hijack_id: theirs } = (await guests.json()) as { hijack_id: string };
    expect((await carl.post(`hijack/${theirs}/release`, undefined, cookie))[0]).toBe(200);
    // What a caller took is theirs to give up, by whatever they came in.
    const own = (await carl.post("hijack/acquire", {}, cookie))[1].hijack_id;
    expect((await carl.post(`hijack/${own}/release`, undefined, cookie))[0]).toBe(200);
    const theOwner = new Caller(app, await tokenFor("ann", ["operator"]));
    expect((await theOwner.post(`hijack/${await bob.acquire()}/release`, undefined, cookie))[0]).toBe(200);
  });

  it("is nobody without the id, or once the lease is over", async () => {
    const { ann, worker } = await session();
    const id = await ann.acquire({ lease_s: 10 });
    worker.take();
    const mismatch = [409, { error: "hijack_id_mismatch" }];
    expect(await ann.post(`hijack/${NOWHERE}/heartbeat`)).toEqual(mismatch);
    expect(await ann.post(`hijack/${NOWHERE}/release`)).toEqual(mismatch);
    const refusal = [403, { error: "not_hijack_owner" }];
    expect(await ann.post(`hijack/${NOWHERE}/step`)).toEqual(refusal);
    expect(await ann.post(`hijack/${NOWHERE}/send`, { keys: "x" })).toEqual(refusal);
    vi.advanceTimersByTime(10_000);
    expect(await ann.post(`hijack/${id}/step`)).toEqual(refusal);
    expect(await ann.post(`hijack/${id}/send`, { keys: "x" })).toEqual(refusal);
    expect(worker.sent).toEqual([]);
  });

  it("reads the screen, and nobody with another id does", async () => {
    const { app, ann, worker } = await session();
    const id = await ann.acquire();
    const path = `hijack/${id}/snapshot`;
    const lease = { ok: true, worker_id: "s1", hijack_id: id, prompt_id: null, lease_expires_at: START + 60 };
    expect(await ann.ask("GET", path)).toEqual([200, { ...lease, snapshot: null }]);
    await app.say(worker, { type: "snapshot", screen: "$ ", ts: 5 });
    const snapshot = { type: "snapshot", screen: "$ ", ts: 5 };
    expect(await ann.ask("GET", path)).toEqual([200, { ...lease, snapshot }]);
    app.evict();
    expect(await ann.ask("GET", path)).toEqual([200, { ...lease, snapshot }]);
    const gone = [404, { error: "invalid or expired hijack session" }];
    expect(await ann.ask("GET", `hijack/${NOWHERE}/snapshot`)).toEqual(gone);
    expect(await ann.ask("GET", `hijack/${NOWHERE}/events`)).toEqual(gone);
    vi.advanceTimersByTime(60_000);
    expect(await ann.ask("GET", path)).toEqual(gone);
  });

  it("reads what happened", async () => {
    const { app, ann, worker } = await session();
    const id = await ann.acquire();
    await app.say(worker, "one");
    await app.say(worker, "two");
    const [status, page] = await ann.ask("GET", `hijack/${id}/events?after_seq=1&limit=1`);
    expect([status, page]).toEqual([
      200,
      {
        ok: true,
        worker_id: "s1",
        hijack_id: id,
        after_seq: 1,
        latest_seq: 3,
        min_event_seq: 1,
        has_more: true,
        events: [{ seq: 2, ts: START, type: "term", data: { type: "term", data: "one", ts: START } }],
        lease_expires_at: START + 60,
      },
    ]);
  });
});

describe("send", () => {
  it("types, and says what the prompt is", async () => {
    const { ann, worker } = await session();
    const id = await ann.acquire();
    worker.take();
    expect(await ann.post(`hijack/${id}/send`, { keys: "ls\r" })).toEqual([
      200,
      {
        ok: true,
        worker_id: "s1",
        hijack_id: id,
        sent: "ls\r",
        matched_prompt_id: null,
        lease_expires_at: START + 60,
      },
    ]);
    expect(worker.sent.splice(0)).toEqual(["ls\r"]);
    worker.broken = true;
    expect(await ann.post(`hijack/${id}/send`, { keys: "x" })).toEqual([409, { error: "no_worker" }]);
  });

  it.each([
    [{}, { error: "keys must be non-empty" }],
    [{ keys: "" }, { error: "keys must be non-empty" }],
    [{ keys: "x".repeat(10_001) }, { error: "keys too long", max: 10_000 }],
    [{ keys: "x", expect_regex: "(a+)+b" }, { error: "unsafe expect_regex: may take too long" }],
    [
      { keys: "x", expect_regex: "a".repeat(201) },
      { error: "expect_regex too long", max: 200 },
    ],
    [{ keys: "x", expect_regex: "(" }, { error: expect.stringContaining("invalid expect_regex") }],
  ])("refuses %o, and types nothing", async (body, refusal) => {
    const { ann, worker } = await session();
    const id = await ann.acquire();
    worker.take();
    expect(await ann.post(`hijack/${id}/send`, body)).toEqual([400, refusal]);
    expect(worker.sent).toEqual([]);
  });

  it("counts characters, and not halves of them", async () => {
    const { ann } = await session();
    const id = await ann.acquire();
    expect((await ann.post(`hijack/${id}/send`, { keys: "\u{1f600}".repeat(10_000) }))[0]).toBe(200);
  });

  /** After how long there is an answer, and which. */
  async function timed<T>(asked: Promise<T>, limitMs = 60_000): Promise<[number, T]> {
    const before = Date.now();
    let after: number | undefined;
    void asked.then(() => {
      after = Date.now() - before;
    });
    // Whose token it is has to be found out first, which takes no time on this clock.
    const timers = vi.getTimerCount();
    while (after === undefined && vi.getTimerCount() === timers) {
      await new Promise((resolve) => setImmediate(resolve));
    }
    for (let waited = 0; waited < limitMs && after === undefined; waited += 10) {
      await vi.advanceTimersByTimeAsync(10);
    }
    return [after as unknown as number, await asked];
  }

  /** What a prompt is told by, as a worker sends it. */
  const prompt = (screen: string, prompt_id: string) => ({ type: "snapshot", screen, prompt_detected: { prompt_id } });

  it("types nothing until the screen is as expected", async () => {
    const { app, ann, worker } = await session();
    const id = await ann.acquire();
    worker.take();
    const asked = ann.post(`hijack/${id}/send`, { keys: "x", expect_regex: "^LOGIN: $", poll_interval_ms: 100 });
    setTimeout(() => void app.say(worker, prompt("busy", "none")), 150);
    let before: unknown;
    setTimeout(() => {
      before = worker.take().map(({ type }) => type);
      void app.say(worker, prompt("one\nlogin: ", "login"));
    }, 450);
    const [after, answer] = await timed(asked);
    expect(after).toBeGreaterThanOrEqual(450);
    expect(after).toBeLessThan(700);
    expect(answer).toMatchObject([200, { sent: "x", matched_prompt_id: "login" }]);
    // The worker is asked, for as long as it says nothing by itself.
    expect(new Set(before as string[])).toEqual(new Set(["snapshot_req"]));
    expect((before as string[]).length).toBeLessThan(5);
    expect(worker.take()).toEqual([typed("x")]);
    const [at, again] = await timed(ann.post(`hijack/${id}/send`, { keys: "y", expect_prompt_id: "login" }));
    expect([at, again[0]]).toEqual([0, 200]);
    expect(worker.take()).toEqual([typed("y")]);
  });

  it.each([
    [{}, 5000],
    [{ timeout_ms: 1 }, 100],
    [{ timeout_ms: "250", poll_interval_ms: 1 }, 250],
    [{ timeout_ms: "soon" }, 5000],
    [{ timeout_ms: 99_999, poll_interval_ms: 99_999 }, 30_000],
  ])("types nothing for a prompt that does not come, with %o after %i ms", async (body, within) => {
    const { app, ann, worker } = await session();
    const id = await ann.acquire({ lease_s: 600 });
    await app.say(worker, prompt("$ ", "shell"));
    worker.take();
    const asked = ann.post(`hijack/${id}/send`, { keys: "x", expect_prompt_id: "login", ...body });
    const [after, answer] = await timed(asked);
    expect(after).toBeGreaterThanOrEqual(within);
    expect(after).toBeLessThan(within + 210);
    expect(answer).toEqual([409, { error: "prompt_guard_not_satisfied", current_prompt_id: "shell" }]);
    expect(worker.takeTypes().filter((type) => type !== "snapshot_req")).toEqual([]);
  });

  it("says that there is no prompt when nobody ever showed one", async () => {
    const { ann } = await session();
    const id = await ann.acquire();
    const asked = ann.post(`hijack/${id}/send`, { keys: "x", expect_prompt_id: "login", timeout_ms: 100 });
    expect((await timed(asked))[1]).toEqual([409, { error: "prompt_guard_not_satisfied", current_prompt_id: null }]);
  });

  it("waits for nothing without the hijack, and types nothing once it is over", async () => {
    const { app, ann, bob, worker } = await session();
    const guarded = { keys: "x", expect_regex: "\\$ $" };
    expect(await ann.post(`hijack/${NOWHERE}/send`, guarded)).toEqual([403, { error: "not_hijack_owner" }]);
    const id = await ann.acquire({ lease_s: 1 });
    expect(await bob.post(`hijack/${id}/send`, guarded)).toEqual([409, { error: "owner_mismatch" }]);
    worker.take();
    const asked = ann.post(`hijack/${id}/send`, guarded);
    setTimeout(() => void app.say(worker, prompt("$ ", "shell")), 1500);
    expect((await timed(asked))[1]).toEqual([403, { error: "not_hijack_owner" }]);
    expect(worker.takeTypes()).not.toContain("term");
  });
});

describe("the input mode", () => {
  it("is set, kept and told", async () => {
    const { app, ann, browser } = await session();
    expect(await ann.post("input_mode", { input_mode: "open" })).toEqual([
      200,
      { ok: true, input_mode: "open", worker_id: "s1" },
    ]);
    expect(browser.take()).toMatchObject([{ type: "hijack_state", input_mode: "open" }]);
    app.evict();
    expect((await app.browser()).take()[0]).toMatchObject({ type: "hello", input_mode: "open" });
    expect((await ann.post("input_mode", { input_mode: "hijack" }))[1]).toMatchObject({ input_mode: "hijack" });
  });

  it("is for the session's owner, for admins, and for who holds a link to type with", async () => {
    const app = new Deployment();
    app.register({
      ...{ owner: "ann", visibility: "public" },
      ...{ control_token_hash: hashToken("drive"), share_token_hash: hashToken("look") },
    });
    const holding = (link: string) => ({ headers: { Cookie: `uterm_tunnel_s1=${link}` } });
    const told = async (path: string, [subject, role]: readonly [string, string], more: Asked = {}) => {
      const asked = { method: "POST", token: await tokenFor(subject, [role]), body: { input_mode: "open" }, ...more };
      const response = await app.ask(path, asked);
      return [response.status, ((await response.json()) as { error?: string }).error];
    };
    const refused = [403, "owner or admin role required"];
    for (const path of ["/worker/s1/input_mode", "/api/sessions/s1/mode"]) {
      expect(await told(path, ["ann", "operator"])).toEqual([200, undefined]);
      expect(await told(path, ["root", "admin"])).toEqual([200, undefined]);
      expect(await told(path, ["carl", "operator"], holding("drive"))).toEqual([200, undefined]);
      expect(await told(path, ["ann", "viewer"])).toEqual(refused);
      expect(await told(path, ["carl", "operator"])).toEqual(refused);
      expect(await told(path, ["carl", "operator"], holding("look"))).toEqual(refused);
    }
  });

  it.each([{}, { input_mode: "" }, { input_mode: "closed" }, { input_mode: 3 }])("is not %o", async (body) => {
    const { ann } = await session();
    expect(await ann.post("input_mode", body)).toEqual([400, { error: "input_mode must be 'hijack' or 'open'" }]);
  });

  it("does not become open under whoever holds the hijack", async () => {
    const { ann } = await session();
    await ann.acquire();
    expect(await ann.post("input_mode", { input_mode: "open" })).toEqual([
      409,
      { error: "Cannot switch to open while hijack is active." },
    ]);
    expect((await ann.post("input_mode", { input_mode: "hijack" }))[0]).toBe(200);
  });
});

describe("disconnect_worker", () => {
  it("is for the session's owner and for admins, and not for who holds a link", async () => {
    const { app, worker } = await session();
    app.register({ owner: "ann", visibility: "public", control_token_hash: hashToken("drive") });
    const headers = { Cookie: "uterm_tunnel_s1=drive" };
    const refused = [403, { error: "owner or admin role required" }];
    const as = async (subject: string, role: string) => new Caller(app, await tokenFor(subject, [role]));
    expect(await (await as("carl", "operator")).post("disconnect_worker")).toEqual(refused);
    expect(await (await as("carl", "operator")).post("disconnect_worker", {}, { headers })).toEqual(refused);
    expect(worker.closed).toEqual([]);
    expect(await (await as("ann", "viewer")).post("disconnect_worker")).toEqual(refused);
    expect(worker.closed).toEqual([]);
    expect((await (await as("ann", "operator")).post("disconnect_worker", {}, { headers }))[0]).toBe(200);
  });

  it("lets the worker go, and says so", async () => {
    const { app, ann, worker, browser } = await session();
    expect(await ann.post("disconnect_worker")).toEqual([200, { ok: true, worker_id: "s1" }]);
    expect(worker.closed).toEqual([{ code: 1001, reason: "disconnected by operator" }]);
    expect(browser.takeTypes()).toEqual(["worker_disconnected"]);
    expect(await ann.post("disconnect_worker")).toEqual([404, { error: "No worker connected." }]);
    await app.hangUp(worker);
    expect(browser.takeTypes()).toEqual([]);
  });
});

describe("what is not there", () => {
  it.each([
    ["GET", "hijack/acquire"],
    ["GET", `hijack/${NOWHERE}/release`],
    ["POST", `hijack/${NOWHERE}/snapshot`],
    ["POST", `hijack/${NOWHERE}/elsewhere`],
    ["POST", "hijack/not-an-id!/step"],
    ["POST", `hijack/${"0".repeat(65)}/step`],
    ["GET", "input_mode"],
    ["POST", "hijack"],
    ["POST", `hijack/${NOWHERE}/step/more`],
  ])("is %s %s", async (method, path) => {
    const { ann } = await session();
    expect(await ann.ask(method, path)).toEqual([404, { error: "not_found", path: `/worker/s1/${path}` }]);
  });

  it("is another session", async () => {
    const { app } = await session();
    const token = await tokenFor("ann", ["admin"]);
    expect((await app.ask("/worker/s2/hijack/acquire", { method: "POST", token })).status).toBe(404);
  });
});
