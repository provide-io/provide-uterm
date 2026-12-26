//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What happened in a session, for somebody who asks and for somebody who watches. */

import { describe, expect, it, onTestFinished, vi } from "vitest";
import type { BrowserRole } from "../hub/index.ts";
import type { RedactionRule } from "../redaction/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { ADMIN, ask, bearer, serve, VIEWER } from "../testing/served.ts";
import type { BootstrappedServer } from "./bootstrap.ts";
import { HEARTBEAT_MS } from "./event-routes.ts";
import { MAX_WATCHERS_PER_WORKER } from "./event-subscription.ts";

type Event = { type: string; data: Record<string, unknown> };

const { published, cases } = loadGolden<{
  event_readers: {
    published: Event[];
    cases: {
      name: string;
      role: BrowserRole;
      policy: Record<string, RedactionRule[]> | null;
      pattern: string | null;
      seen: Event[];
    }[];
  };
}>("security_output_golden.json").event_readers;

const EVENTS = "/api/sessions/s1/events";
const SHARED = bearer("share:s1:one", ["viewer"]);

/** A server whose session has a worker, which says nothing by itself. */
function served(...options: Parameters<typeof serve>): BootstrappedServer {
  const server = serve(...options);
  server.hub.registerWorker("s1", { sendText: async () => undefined }, "open");
  return server;
}

async function publish({ hub }: BootstrappedServer): Promise<void> {
  for (const { type, data } of published) {
    await (type === "snapshot" ? hub.commitSnapshotEvent("s1", data) : hub.appendEvent("s1", type, data));
  }
}

/** Who reads a stream, piece by piece. */
async function streamed(server: BootstrappedServer, query = "", headers = ADMIN) {
  const response = await server.app.handle(new Request(`http://127.0.0.1${EVENTS}/stream${query}`, { headers }));
  const reader = (response.body as ReadableStream<Uint8Array>).getReader();
  onTestFinished(() => reader.cancel().catch(() => undefined));
  const next = async (): Promise<string | undefined> => {
    const { value } = await reader.read();
    return value && new TextDecoder().decode(value);
  };
  return { response, reader, next, event: async () => JSON.parse(((await next()) as string).slice("data: ".length)) };
}

const plain = (events: Event[]) => events.map(({ type, data }) => ({ type, data }));

describe("what a reader sees of the events", () => {
  it.each(cases)("$name", async ({ role, policy, pattern, seen }) => {
    const server = served(undefined, undefined, {
      ...(policy === null ? {} : { outputPolicy: async (reader) => policy[reader.role] ?? [] }),
    });
    const headers = bearer("somebody", [role]);
    const filter = pattern === null ? "" : `&pattern=${pattern}`;
    const watching = ask(
      server,
      "GET",
      `${EVENTS}/watch?timeout_ms=100&max_events=${published.length}${filter}`,
      undefined,
      headers,
    );
    const stream = await streamed(server, `?${filter}`, headers);
    await publish(server);
    server.hub.events.closeWorker("s1");

    const { body } = await watching;
    expect(plain(body.events)).toEqual(seen);
    expect(body.events.every((event: { worker_id: string }) => event.worker_id === "s1")).toBe(true);
    const lines: Event[] = [];
    for (let event = await stream.event(); event.type !== "worker_disconnected"; event = await stream.event()) {
      lines.push(event);
    }
    expect(plain(lines)).toEqual(seen);
    if (pattern === null) {
      expect(plain((await ask(server, "GET", EVENTS, undefined, headers)).body)).toEqual(seen);
    }
  });
});

describe("the events so far", () => {
  it("are the newest, oldest first, and a hundred unless told otherwise", async () => {
    const server = served();
    for (let at = 0; at < 120; at += 1) {
      await server.hub.appendEvent("s1", "e");
    }
    const seqs = async (query = "") =>
      (await ask(server, "GET", EVENTS + query)).body.map(({ seq }: { seq: number }) => seq);
    expect(await seqs("?limit=2")).toEqual([119, 120]);
    expect((await seqs()).length).toBe(100);
  });

  it("are none in a session that never had a worker", async () => {
    expect(await ask(serve(), "GET", EVENTS)).toEqual({ status: 200, body: [] });
  });
});

describe("a reader who may not, or asks for what cannot be", () => {
  it.each(["", "/watch", "/stream"])("is refused at %j", async (path) => {
    const server = served([{ session_id: "s1", visibility: "private" }]);
    expect((await ask(server, "GET", EVENTS + path, undefined, VIEWER)).status).toBe(403);
    expect(await ask(server, "GET", `/api/sessions/none/events${path}`)).toEqual({
      status: 404,
      body: { detail: "unknown session: none" },
    });
  });

  it.each([
    ["?limit=0", ["limit"]],
    ["?limit=501", ["limit"]],
    ["/watch?timeout_ms=99&max_events=201", ["timeout_ms", "max_events"]],
    ["/watch?timeout_ms=30001&max_events=0", ["timeout_ms", "max_events"]],
    [`/watch?event_types=${"x".repeat(501)}&pattern=${"x".repeat(201)}`, ["event_types", "pattern"]],
    [`/stream?event_types=${"x".repeat(501)}&pattern=${"x".repeat(201)}`, ["event_types", "pattern"]],
  ])("is told what is wrong: %.30s", async (query, wrong) => {
    const { status, body } = await ask(served(), "GET", EVENTS + query);
    expect([status, body.detail.map(({ loc }: { loc: string[] }) => loc[1])]).toEqual([422, wrong]);
  });

  it("is one too many, and leaves room again", async () => {
    const server = served([{ session_id: "s1" }], { max_connections_per_principal: 1 });
    const stream = await streamed(server);
    const refused = { status: 429, body: { detail: "too many open event streams" } };
    expect(await ask(server, "GET", `${EVENTS}/watch`)).toEqual(refused);
    expect(await ask(server, "GET", `${EVENTS}/stream`)).toEqual(refused);
    expect((await ask(server, "GET", `${EVENTS}/watch?timeout_ms=100`, undefined, VIEWER)).status).toBe(200);
    await stream.reader.cancel();
    expect((await ask(server, "GET", `${EVENTS}/watch?timeout_ms=100`)).status).toBe(200);
    expect(server.hub.events.watcherCount("s1")).toBe(0);
  });

  it("is one too many for the session", async () => {
    const server = served([{ session_id: "s1" }], { max_connections_per_principal: 1 });
    for (let at = 0; at < MAX_WATCHERS_PER_WORKER; at += 1) {
      server.hub.events.watch("s1", { onEvent: () => undefined, onClosed: () => undefined });
    }
    const refused = { status: 429, body: { detail: "too many watchers of this session" } };
    expect(await ask(server, "GET", `${EVENTS}/watch`)).toEqual(refused);
    // And holds no place for it.
    expect(await ask(server, "GET", `${EVENTS}/watch`)).toEqual(refused);
  });
});

describe("waiting for events", () => {
  it("ends with as many as were asked for, of the types asked for", async () => {
    const server = served();
    const waiting = ask(server, "GET", `${EVENTS}/watch?max_events=2&event_types=one,two&timeout_ms=30000`);
    await vi.waitFor(() => expect(server.hub.events.watcherCount("s1")).toBe(1));
    for (const type of ["one", "o", "two", "one"]) {
      await server.hub.appendEvent("s1", type);
    }
    const { body } = await waiting;
    expect(body.events.map(({ type }: Event) => type)).toEqual(["one", "two"]);
    expect([body.dropped_count, body.timed_out]).toEqual([0, false]);
  });

  it("ends with the time, and with the worker", async () => {
    const server = served();
    expect((await ask(server, "GET", `${EVENTS}/watch?timeout_ms=100`)).body).toEqual({
      events: [],
      dropped_count: 0,
      timed_out: true,
    });
    const waiting = ask(server, "GET", `${EVENTS}/watch?timeout_ms=30000`);
    await vi.waitFor(() => expect(server.hub.events.watcherCount("s1")).toBe(1));
    server.hub.events.closeWorker("s1");
    expect((await waiting).body).toMatchObject({ events: [], timed_out: false });
  });

  it("ends when nobody waits for the answer any more", async () => {
    const server = served();
    const gone = new AbortController();
    const waiting = server.app.handle(
      new Request(`http://127.0.0.1${EVENTS}/watch?timeout_ms=30000`, { headers: ADMIN, signal: gone.signal }),
    );
    await vi.waitFor(() => expect(server.hub.events.watcherCount("s1")).toBe(1));
    gone.abort();
    await waiting;
    expect(server.hub.events.watcherCount("s1")).toBe(0);
  });

  it("brings nothing to somebody whose access was taken back meanwhile", async () => {
    const server = served();
    const waiting = ask(server, "GET", `${EVENTS}/watch?max_events=1&timeout_ms=30000`, undefined, SHARED);
    await vi.waitFor(() => expect(server.hub.events.watcherCount("s1")).toBe(1));
    const revoke = await ask(server, "POST", "/api/sessions/s1/viewers/revoke");
    expect(revoke.body.closed).toBe(1);
    expect(await waiting).toEqual({ status: 403, body: { detail: "insufficient privileges" } });
  });
});

describe("a stream of events", () => {
  it("says what it is, and brings them as they come", async () => {
    const server = served();
    const { response, next } = await streamed(server, "?event_types=%20one%20,,two");
    expect(Object.fromEntries(response.headers)).toMatchObject({
      "content-type": "text/event-stream; charset=utf-8",
      "cache-control": "no-cache",
      "x-accel-buffering": "no",
    });
    await server.hub.appendEvent("s1", "o");
    const { ts } = await server.hub.appendEvent("s1", "one", { k: "é" });
    expect(await next()).toBe(
      `data: {"worker_id":"s1","seq":2,"ts":${JSON.stringify(ts)},"type":"one","data":{"k":"é"}}\n\n`,
    );
    server.hub.events.closeWorker("s1");
    expect(await next()).toBe('data: {"type":"worker_disconnected"}\n\n');
    expect(await next()).toBeUndefined();
  });

  it("leaves its place to another once it has ended with its worker", async () => {
    const server = served([{ session_id: "s1" }], { max_connections_per_principal: 1 });
    const { event } = await streamed(server);
    server.hub.events.closeWorker("s1");
    expect(await event()).toEqual({ type: "worker_disconnected" });
    expect((await ask(server, "GET", `${EVENTS}/watch?timeout_ms=100`)).status).toBe(200);
  });

  it("says that it is still there", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
    onTestFinished(() => void vi.useRealTimers());
    const { next } = await streamed(served());
    await vi.advanceTimersByTimeAsync(HEARTBEAT_MS);
    expect(await next()).toBe('data: {"type":"heartbeat"}\n\n');
  });

  it("ends for a share viewer whose access is taken back, and for nobody else", async () => {
    const records: object[] = [];
    const quiet = () => undefined;
    const logger = {
      trace: quiet,
      debug: quiet,
      info: (it: { action?: string }) => void (!["auth.success", undefined].includes(it.action) && records.push(it)),
      warn: quiet,
      error: quiet,
    };
    const server = served(undefined, undefined, { logger: { ...logger, child: () => logger as never } as never });
    const shared = await streamed(server, "", SHARED);
    const other = await streamed(server, "", VIEWER);
    const { body } = await ask(server, "POST", "/api/sessions/s1/viewers/revoke", { subject: "share:s1:one" });
    expect(body).toMatchObject({ closed: 1, subject: "share:s1:one" });
    // It is told once, and counted once.
    expect((await ask(server, "POST", "/api/sessions/s1/viewers/revoke")).body).toMatchObject({ closed: 0 });
    expect(records).toMatchObject([
      {
        action: "session.viewers.revoke",
        detail: { closed: 1, revoked_at: expect.any(Number), subject: "share:s1:one" },
      },
      { action: "session.viewers.revoke", detail: { closed: 0, revoked_at: expect.any(Number) } },
    ]);
    await server.hub.appendEvent("s1", "e");
    expect(await shared.next()).toBe('data: {"type":"viewer_access_revoked","reason":"viewer access revoked"}\n\n');
    expect(await shared.next()).toBeUndefined();
    expect((await other.event()).type).toBe("e");
    expect((await ask(server, "GET", EVENTS, undefined, SHARED)).status).toBe(403);
  });

  it("ends when nobody can say what must be hidden in it", async () => {
    const server = served(undefined, undefined, {
      outputPolicy: async () => {
        throw new Error("policy down");
      },
    });
    const { next } = await streamed(server);
    await server.hub.appendEvent("s1", "e");
    await expect(next()).rejects.toThrow("policy down");
    expect(server.hub.events.watcherCount("s1")).toBe(0);
  });
});
