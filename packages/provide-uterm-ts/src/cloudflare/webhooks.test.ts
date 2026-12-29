//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { createHmac } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { encodeControlFrame } from "../control-channel/index.ts";
import { type Asked, Deployment, ORIGIN, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { sdkLogs } from "../testing/sdk-logs.ts";
import { isEncrypted, MAX_INFLIGHT_WEBHOOKS, WEBHOOK_TIMEOUT_MS, webhookUrlProblem } from "./index.ts";

const START = 1_800_000_000;
const HOOK = "https://hooks.example.test/in";
const SIGNING = { secret: "s3cret" }; // pragma: allowlist secret
/** Any 32 bytes. */
const KEY = Buffer.alloc(32, 7).toString("base64");

/** What was posted, and what the other end does about it. */
let posted: Array<{ url: string; init: RequestInit & { headers: Record<string, string>; body: string } }>;
let answer: (init: RequestInit) => Promise<Response>;

beforeEach(async () => {
  await stubWorkerd();
  posted = [];
  answer = async () => new Response(null, { status: 204 });
  const provider = globalThis.fetch;
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (init?.method !== "POST") {
      return await provider(url);
    }
    posted.push({ url, init: init as (typeof posted)[number]["init"] });
    return await answer(init);
  });
  warnings = sdkLogs();
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance"] });
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

type Answer = [number, Record<string, unknown>];

async function as(
  app: Deployment,
  who: string,
  method: string,
  path = "",
  body?: unknown,
  more: Asked = {},
): Promise<Answer> {
  const [subject, role] = who.split("/") as [string, string];
  const response = await app.ask(`/api/sessions/s1/webhooks${path}`, {
    method,
    token: await tokenFor(subject, [role]),
    body,
    ...more,
  });
  return [response.status, (await response.json()) as Record<string, unknown>];
}

/** Ann's session, which everybody may see. */
function session(settings: Record<string, unknown> = {}): Deployment {
  const app = new Deployment("s1", settings);
  app.register({ owner: "ann", visibility: "public" });
  return app;
}

const ANN = "ann/operator";

/** Register a webhook. @returns Its id. */
async function register(app: Deployment, body: Record<string, unknown> = {}): Promise<string> {
  const [status, said] = await as(app, ANN, "POST", "", { url: HOOK, ...body });
  expect(status).toBe(200);
  return said.webhook_id as string;
}

let warnings: ReturnType<typeof sdkLogs>;

describe("a webhook", () => {
  it("is registered, listed and taken away", async () => {
    const app = session();
    const [status, said] = await as(app, ANN, "POST", "", { url: HOOK, event_types: ["term"], pattern: "a|b" });
    const shown = {
      webhook_id: expect.stringMatching(/^[0-9a-f]{32}$/),
      session_id: "s1",
      url: HOOK,
      event_types: ["term"],
      pattern: "a|b",
    };
    expect([status, said]).toEqual([200, shown]);
    const other = await register(app);
    app.evict();
    expect(await as(app, ANN, "GET")).toEqual([
      200,
      { webhooks: [said, { webhook_id: other, session_id: "s1", url: HOOK, event_types: null, pattern: null }] },
    ]);
    const id = said.webhook_id as string;
    expect(await as(app, ANN, "DELETE", `/${id}`)).toEqual([200, { ok: true, webhook_id: id }]);
    expect(await as(app, ANN, "DELETE", `/${id}`)).toEqual([404, { error: "not_found", webhook_id: id }]);
    expect((await as(app, ANN, "GET"))[1].webhooks).toHaveLength(1);
  });

  it("is for the session's owner and for admins", async () => {
    const app = session();
    const id = await register(app);
    for (const who of ["bob/viewer", "bob/operator", "ann/viewer"]) {
      expect(await as(app, who, "POST", "", { url: HOOK })).toEqual([403, { error: "forbidden" }]);
      expect(await as(app, who, "DELETE", `/${id}`)).toEqual([403, { error: "forbidden" }]);
      // Not even to know of, for it says where the session's output goes.
      expect(await as(app, who, "GET")).toEqual([403, { error: "forbidden" }]);
    }
    expect((await as(app, "root/admin", "GET"))[0]).toBe(200);
    expect((await as(app, "root/admin", "DELETE", `/${id}`))[0]).toBe(200);
    expect((await as(app, "root/admin", "POST", "", { url: HOOK }))[0]).toBe(200);
  });

  it("is not made for a session that is deleted meanwhile", async () => {
    const app = session();
    const token = await tokenFor("ann", ["operator"]);
    let say: (text: string) => void = () => undefined;
    let body: ReadableStream | undefined;
    const reading = new Promise<void>((resolve) => {
      const pull = (sender: ReadableStreamDefaultController): void => {
        say = (text) => {
          sender.enqueue(Buffer.from(text));
          sender.close();
        };
        resolve();
      };
      body = new ReadableStream({ pull }, { highWaterMark: 0 });
    });
    const headers = { Authorization: `Bearer ${token}`, "Content-Type": "application/json" };
    const slow = { method: "POST", headers, body, duplex: "half" } as RequestInit;
    const answered = app.runtime.fetch(new Request(`${ORIGIN}/api/sessions/s1/webhooks`, slow));
    await reading;
    expect((await app.ask("/api/sessions/s1", { method: "DELETE", token })).status).toBe(200);
    say(JSON.stringify({ url: HOOK, ...SIGNING }));
    const refused = await answered;
    expect([refused.status, await refused.json()]).toEqual([404, { error: "not_found" }]);
    expect(app.ctx.rows("webhooks")).toBe(0);
  });

  it("is only ever this session's", async () => {
    const app = session();
    app.store.saveWebhook("w2", "s2", HOOK);
    expect((await as(app, ANN, "DELETE", "/w2"))[0]).toBe(404);
    expect((await as(app, ANN, "GET"))[1]).toEqual({ webhooks: [] });
  });

  it("does not show what is secret of it", async () => {
    const app = session({ WEBHOOK_SECRET_KEY: KEY });
    const url = "https://user:pass@hooks.example.test/in?token=xyz"; // pragma: allowlist secret
    const [, said] = await as(app, ANN, "POST", "", { url, ...SIGNING });
    const [, listed] = await as(app, ANN, "GET");
    for (const text of [JSON.stringify(said), JSON.stringify(listed)]) {
      expect(text).toContain("https://***@hooks.example.test/in?***");
      expect(text).not.toMatch(/s3cret|pass|xyz|secret/);
    }
    expect(isEncrypted(String(app.store.loadWebhooks("s1")[0]?.secret))).toBe(true);
  });

  it.each([
    [{}, "url is required"],
    [{ url: "" }, "url is required"],
    [{ url: 5 }, "url is required"],
    [{ url: "http://hooks.example.test/" }, "url must use https"],
    [{ url: HOOK, event_types: "term" }, "event_types must be a list of strings"],
    [{ url: HOOK, event_types: ["term", 1] }, "event_types must be a list of strings"],
    [{ url: HOOK, pattern: 5 }, "invalid pattern: not a string"],
    [{ url: HOOK, pattern: "a".repeat(257) }, "invalid pattern: longer than 256 characters"],
    [{ url: HOOK, pattern: "(" }, "invalid pattern: not a valid regex"],
    [{ url: HOOK, pattern: "(a+)+" }, "invalid pattern: may take too long"],
    [{ url: HOOK, secret: { a: 1 } }, "secret must be a string"],
  ])("is not %o", async (body, error) => {
    const app = session();
    expect(await as(app, ANN, "POST", "", body)).toEqual([422, { error }]);
    expect(app.ctx.rows("webhooks")).toBe(0);
  });

  it("may have a pattern of 256 characters, and leave out what it has none of", async () => {
    const app = session();
    await register(app, { pattern: "a".repeat(256), secret: null, event_types: null });
    await register(app, { pattern: null, secret: "" });
    expect(app.store.loadWebhooks("s1")).toMatchObject([
      { secret: null, event_types: null },
      { pattern: null, secret: null },
    ]);
  });
});

describe("where a webhook goes", () => {
  it.each([
    HOOK,
    "https://hooks.example.test./in",
    "https://8.8.8.8/",
    "https://[2606:4700::1111]:8443/x",
    "https://fcbarcelona.example/",
    "HTTPS://a.b/",
    "https://hooks.example.test/a\\b",
    "https://hooks.example.test?a=\\b",
    "https://hooks.example.test#\\",
  ])("may be %s", (url) => {
    expect(webhookUrlProblem(url)).toBeUndefined();
  });

  it.each([
    ["not a url", "url is not a valid URL"],
    ["https://", "url is not a valid URL"],
    ["http://hooks.example.test/", "url must use https"],
    ["ftp://hooks.example.test/", "url must use https"],
    ["https://localhost/", "url host is not allowed"],
    ["https://api.localhost/", "url host is not allowed"],
    ["https://metadata/", "url host is not allowed"],
    ["https://metadata./", "url host is not allowed"],
    ["https://metadata.google.internal/", "url host is not allowed"],
    ["https://metadata.google.internal./", "url host is not allowed"],
    ["https://127.0.0.1/", "url host is not allowed"],
    ["https://2130706433/", "url host is not allowed"],
    ["https://0x7f.1/", "url host is not allowed"],
    ["https://10.0.0.1/", "url host is not allowed"],
    ["https://172.16.0.1/", "url host is not allowed"],
    ["https://192.168.1.1/", "url host is not allowed"],
    ["https://169.254.169.254/", "url host is not allowed"],
    ["https://100.64.0.1/", "url host is not allowed"],
    ["https://0.0.0.0/", "url host is not allowed"],
    ["https://[::1]/", "url host is not allowed"],
    ["https://[fd00::1]/", "url host is not allowed"],
    ["https://[fe80::1]/", "url host is not allowed"],
    ["https://[::ffff:10.0.0.1]/", "url host is not allowed"],
    // Where one reader's host ends, another's goes on.
    ["https://hooks.example.test\\@10.0.0.1/", "url host is not allowed"],
    ["https://hooks.example.test\\in", "url host is not allowed"],
    ["https:\\\\hooks.example.test/in", "url host is not allowed"],
  ])("may not be %s", (url, problem) => {
    expect(webhookUrlProblem(url)).toBe(problem);
  });
});

describe("a delivery", () => {
  it("carries the event, signed, and is followed nowhere", async () => {
    const app = session({ WEBHOOK_SECRET_KEY: KEY });
    const id = await register(app, SIGNING);
    app.evict();
    const worker = await app.worker();
    posted = [];
    await app.say(worker, "hello");
    const [{ url, init }] = posted as [(typeof posted)[0]];
    expect(posted).toHaveLength(1);
    expect(url).toBe(HOOK);
    expect(init).toMatchObject({ method: "POST", redirect: "manual", signal: expect.any(AbortSignal) });
    expect(init.headers).toEqual({
      "content-type": "application/json",
      "x-uterm-signature": `sha256=${createHmac("sha256", SIGNING.secret).update(init.body).digest("hex")}`,
    });
    expect(JSON.parse(init.body)).toEqual({
      webhook_id: id,
      session_id: "s1",
      event: { seq: 2, ts: START, type: "term", data: { type: "term", data: "hello", ts: START } },
      timestamp: START,
    });
  });

  it("is not signed without a secret, or with one that cannot be read any more", async () => {
    const app = session({ WEBHOOK_SECRET_KEY: KEY });
    await register(app);
    expect(app.store.loadWebhooks("s1")).toMatchObject([{ secret: null }]);
    await register(app, SIGNING);
    app.env.WEBHOOK_SECRET_KEY = undefined;
    await app.worker();
    expect(posted.map(({ init }) => init.headers)).toEqual([
      { "content-type": "application/json" },
      { "content-type": "application/json" },
    ]);
  });

  it("is of the events that were asked for", async () => {
    const app = session();
    await register(app, { url: `${HOOK}/types`, event_types: ["term", "snapshot"] });
    await register(app, { url: `${HOOK}/none`, event_types: [] });
    await register(app, { url: `${HOOK}/screen`, pattern: "error|fail" });
    const worker = await app.worker();
    const said = (): string[] => {
      const all = posted.map(({ url, init }) => `${url.slice(HOOK.length + 1)} ${JSON.parse(init.body).event.type}`);
      posted = [];
      return all;
    };
    // A pattern is for screens, and lets everything else through.
    expect(said()).toEqual(["screen worker_connected"]);
    await app.say(worker, "output");
    expect(said()).toEqual(["types term", "screen term"]);
    await app.say(worker, { type: "snapshot", screen: "all is well" });
    expect(said()).toEqual(["types snapshot"]);
    await app.say(worker, { type: "snapshot", screen: "it failed" });
    expect(said()).toEqual(["types snapshot", "screen snapshot"]);
    // Not beyond what is searched at once.
    await app.say(worker, { type: "snapshot", screen: `${"x".repeat(8188)}fail` });
    expect(said()).toEqual(["types snapshot", "screen snapshot"]);
    await app.say(worker, { type: "snapshot", screen: `${"x".repeat(8189)}fail` });
    expect(said()).toEqual(["types snapshot"]);
  });

  it("does not go where one that was registered elsewhere may have been let", async () => {
    const app = session();
    app.store.saveWebhook("w1", "s1", "https://user:pass@172.16.0.1/in"); // pragma: allowlist secret
    app.store.saveWebhook("w2", "s1", HOOK, { pattern: "(a+)+" });
    const worker = await app.worker();
    await app.say(worker, { type: "snapshot", screen: "aa" });
    expect(posted.map(({ url }) => url)).toEqual([HOOK]);
    expect(warnings).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_webhook_delivery_failed" },
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_webhook_pattern_rejected", error: "Error" },
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_webhook_delivery_failed" },
    ]);
  });

  it("that fails is given up, and costs nobody anything", async () => {
    const app = session();
    await register(app, { url: `${HOOK}?token=abc` });
    await register(app, { url: `${HOOK}/other` });
    const browser = await app.browser();
    browser.take();
    const outcomes: Array<() => Promise<Response>> = [
      async () => {
        throw new TypeError(`cannot reach ${HOOK}?token=abc`);
      },
      async () => new Response("moved", { status: 302, headers: { Location: "https://elsewhere.example.test/" } }),
    ];
    answer = () => (outcomes.shift() as () => Promise<Response>)();
    await app.worker();
    expect(posted.map(({ url }) => url)).toEqual([`${HOOK}?token=abc`, `${HOOK}/other`]);
    expect(warnings).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_webhook_delivery_failed" },
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_webhook_delivery_failed" },
    ]);
    expect(JSON.stringify(warnings)).not.toMatch(/https:|token|abc/);
    expect(browser.takeTypes()).toEqual(["worker_connected"]);
  });

  it("does not wait for ever, and holds nothing up", async () => {
    const timeout = vi.spyOn(AbortSignal, "timeout");
    const app = session();
    await register(app, { event_types: ["worker_connected", "term"] });
    let finish: () => void = () => undefined;
    const pending = new Promise<Response>((resolve) => {
      finish = () => resolve(new Response(null));
    });
    answer = () => pending;
    const ringing = app.runtime.fetch(
      new Request("https://uterm.example.test/ws/worker/s1/term", {
        headers: { Upgrade: "websocket", Authorization: `Bearer ${app.env.WORKER_BEARER_TOKEN}` },
      }),
    );
    expect((await ringing).status).toBe(101);
    const [worker] = app.ctx.sockets as [(typeof app.ctx.sockets)[0]];
    // One is under way for the worker's coming.
    for (let sent = 1; sent < MAX_INFLIGHT_WEBHOOKS + 2; sent += 1) {
      await app.runtime.webSocketMessage(worker, `line ${sent}`);
    }
    // Which nobody asked for, so there is nothing to drop.
    await app.runtime.webSocketMessage(worker, encodeControlFrame({ type: "snapshot", screen: "$ " }));
    await new Promise((resolve) => setImmediate(resolve));
    expect(posted).toHaveLength(MAX_INFLIGHT_WEBHOOKS);
    expect(app.ctx.rows("session_events")).toBe(MAX_INFLIGHT_WEBHOOKS + 3);
    expect(warnings).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_webhook_backlog_full" },
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_webhook_backlog_full" },
    ]);
    expect(timeout).toHaveBeenCalledWith(WEBHOOK_TIMEOUT_MS);
    finish();
    await app.ctx.settle();
    await app.say(worker, "again");
    expect(posted).toHaveLength(MAX_INFLIGHT_WEBHOOKS + 1);
  });
});
