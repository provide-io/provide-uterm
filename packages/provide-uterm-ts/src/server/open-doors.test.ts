//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server does about whatever is open when a right is withdrawn, by the corpus of the reference. */

import { describe, expect, it, onTestFinished, vi } from "vitest";
import { must } from "../testing/golden.ts";
import { recording } from "../testing/recording-logger.ts";
import { ask, converse, serve } from "../testing/served.ts";
import { built, follow } from "../testing/sharing.ts";
import { FakeSocket, joinWorker, known, settled, WORKER_TOKEN } from "../testing/socket-harness.ts";
import { type Ended, type Person, WITHDRAWN } from "../testing/withdrawn.ts";
import type { BootstrapOptions } from "./bootstrap.ts";
import { guardedAnswer, guardedSocket, visitAt, visitsOf } from "./open-doors.ts";
import { tunnelsOf } from "./tunnels.ts";
import { CHANGED } from "./withdrawal.ts";
import { SessionJudge } from "./withdrawal-judge.ts";

const { wire, scenarios } = WITHDRAWN;

const AUTH = {
  mode: "header",
  header_mode_acknowledged: true,
  worker_bearer_token: WORKER_TOKEN,
  api_keys_enabled: true,
};

const headersOf = ({ subject, role, tenant }: Person): Record<string, string> => ({
  "x-uterm-principal": subject,
  "x-uterm-role": role,
  ...(tenant === null ? {} : { "x-uterm-tenant": tenant }),
});

/** The server of a scenario: its sessions, a worker in the first, and a link of each kind to that. */
async function scenario(options: BootstrapOptions = {}) {
  const sessions = wire.map((session) => ({ ...session, connector_type: "shell", input_mode: "hijack" }));
  const { server, app } = built(() => serve(sessions, { auth: AUTH }, options));
  onTestFinished(() => visitsOf(app).closeAll());
  const grant = tunnelsOf(app).open("s1", { type: "terminal", ttlS: 3600, clientAddress: undefined });
  const worker = await joinWorker(server.hub, "s1");
  onTestFinished(() => worker.leave());
  worker.news();
  const { shareInvite, controlInvite } = grant;
  const links = {
    watch: (await follow(server, `/s/s1?invite=${shareInvite}`)).held.cookie,
    drive: (await follow(server, `/s/s1?invite=${controlInvite}`)).held.cookie,
  };
  return { server, app, worker, links };
}

/** What stays open, and how it ended once it has. */
type Kept = () => Promise<Ended | undefined>;

/** A request that takes its time, and may answer bit by bit. */
function asking(answering: Promise<Response>): Kept {
  let ended: Ended | undefined;
  const reads = async () => {
    const answer = await answering;
    const text = await answer.text();
    const last = text.trim().split("\n\n").at(-1) as string;
    ended = answer.ok
      ? { status: answer.status, event: JSON.parse(last.slice("data: ".length)) }
      : { status: answer.status, detail: JSON.parse(text).detail };
  };
  void reads();
  return async () => ended;
}

describe("what is open", () => {
  it.each(scenarios)("$name", async ({ steps }) => {
    const { server, worker, links } = await scenario();
    const kept = new Map<string, Kept>();
    let key = { key: "", key_id: "" };
    for (const step of steps) {
      const { what, person, link, path, keep, role, method, body, status } = step;
      const headers: Record<string, string> = typeof person === "string" ? { "x-api-key": key.key } : headersOf(person);
      if (link) {
        headers.cookie = links[link];
      }
      if (method !== undefined) {
        const answer = await ask(server, method, path.replace("{key_id}", key.key_id), body, headers);
        expect(answer.status, what).toBe(status);
        if (path === "/api/keys") {
          key = answer.body;
        } else if (keep !== undefined) {
          const { hijack_id: hijackId } = answer.body;
          kept.set(keep, async () => (server.hub.liveLease("s1", hijackId) ? undefined : {}));
        }
      } else if (role !== undefined) {
        const socket = (await converse(server, path, headers)) as FakeSocket;
        onTestFinished(() => socket.leave());
        await settled();
        expect(socket.of("hello")[0]?.role, what).toBe(role);
        kept.set(must(keep, what), async () => socket.closed);
      } else {
        const gone = new AbortController();
        const request = new Request(`http://127.0.0.1${path}`, { headers, signal: gone.signal });
        kept.set(must(keep, what), asking(server.app.handle(request)));
        onTestFinished(() => gone.abort());
      }
      await settled();
      const ended: Record<string, Ended> = {};
      for (const [name, isEnded] of kept) {
        const end = await isEnded();
        if (end !== undefined) {
          ended[name] = end;
          kept.delete(name);
        }
      }
      expect(ended, what).toEqual(step.ended);
      const told = worker.news().filter(({ type }) => type === "control");
      expect(
        told.map(({ action }) => action),
        what,
      ).toEqual(step.worker);
    }
  });
});

const ALICE = headersOf({ subject: "alice", role: "operator", tenant: "acme" });
const BOB = headersOf({ subject: "bob", role: "operator", tenant: "acme" });
const ENDED = { type: "access_changed", reason: "your access to this session has changed" };
const STREAM = "/api/sessions/s1/events/stream";

const get = (path: string, headers = BOB, signal?: AbortSignal) =>
  new Request(`http://127.0.0.1${path}`, { headers, ...(signal && { signal }) });
const hide = { visibility: "private" };

describe("a request that takes its time", () => {
  it("is over with its answer, whatever that is", async () => {
    const { server, app } = await scenario();
    const paths = [
      ["/api/sessions/s1/events/watch?timeout_ms=100", 200],
      ["/api/sessions/s1/snapshot", 200],
      ["/api/sessions/none/snapshot", 404],
      ["/worker/s1/hijack/00000000-0000-0000-0000-000000000000/snapshot", 404],
      ["/api/sessions/s1/events/stream?pattern=(", 422],
    ] as const;
    for (const [path, status] of paths) {
      expect((await ask(server, "GET", path, undefined, BOB)).status, path).toBe(status);
      expect(visitsOf(app).all(), path).toEqual([]);
    }
  });

  it("is over when it fails, and it is told so", async () => {
    const { server, app } = await scenario();
    vi.spyOn(server.hub, "getLastSnapshot").mockRejectedValue(new Error("the screen is lost"));
    await expect(server.app.handle(get("/api/sessions/s1/snapshot"))).rejects.toThrow("the screen is lost");
    expect(visitsOf(app).all()).toEqual([]);
  });

  it("is refused at once when it ends, whatever it would have been answered", async () => {
    const { server, app } = await scenario();
    let fail: (error: Error) => void = () => undefined;
    vi.spyOn(server.hub.polling, "waitForSnapshot").mockImplementation(
      () =>
        new Promise((_resolve, reject) => {
          fail = reject;
        }),
    );
    const waiting = server.app.handle(get("/api/sessions/s1/snapshot?wait_ms=10000"));
    await settled();
    await ask(server, "PATCH", "/api/sessions/s1", hide, ALICE);
    const answer = await waiting;
    expect([answer.status, await answer.json()]).toEqual([403, { detail: "insufficient privileges" }]);
    expect(visitsOf(app).all()).toEqual([]);
    // Nobody waits for it any more, so nobody hears of it.
    fail(new Error("too late"));
    await settled();
  });

  it("leaves no reader behind when it ends", async () => {
    const { server } = await scenario();
    const waiting = server.app.handle(get("/api/sessions/s1/events/watch?timeout_ms=30000"));
    await vi.waitFor(() => expect(server.hub.events.watcherCount("s1")).toBe(1));
    await ask(server, "PATCH", "/api/sessions/s1", hide, ALICE);
    expect((await waiting).status).toBe(403);
    await vi.waitFor(() => expect(server.hub.events.watcherCount("s1")).toBe(0));
  });

  it("is looked at once more before it is answered", async () => {
    const { server } = await scenario();
    const shown = server.hub.getLastSnapshot.bind(server.hub);
    vi.spyOn(server.hub, "getLastSnapshot").mockImplementation(async (...asked) => {
      await ask(server, "PATCH", "/api/sessions/s1", hide, ALICE);
      return shown(...asked);
    });
    expect((await ask(server, "GET", "/api/sessions/s1/snapshot", undefined, BOB)).status).toBe(403);
  });
});

describe("a stream of events", () => {
  /** Bob's stream, piece by piece. */
  async function streaming(options: BootstrapOptions = {}) {
    const there = await scenario(options);
    const answer = await there.server.app.handle(get(STREAM));
    const reader = (answer.body as ReadableStream<Uint8Array>).getReader();
    const next = async () => {
      const { done, value } = await reader.read();
      return done ? undefined : JSON.parse(new TextDecoder().decode(value).slice("data: ".length));
    };
    return { ...there, answer, reader, next };
  }

  it("says why it ends, after all that it has said, and is over", async () => {
    const { server, app, answer, next } = await streaming();
    expect(answer.headers.get("content-type")).toBe("text/event-stream; charset=utf-8");
    await server.hub.appendEvent("s1", "one");
    expect((await next()).type).toBe("one");
    expect(visitsOf(app).of("s1")).toHaveLength(1);
    await ask(server, "PATCH", "/api/sessions/s1", hide, ALICE);
    await settled();
    await server.hub.appendEvent("s1", "two");
    expect(await next()).toEqual(ENDED);
    expect(await next()).toBeUndefined();
    expect(visitsOf(app).all()).toEqual([]);
    expect(server.hub.events.watcherCount("s1")).toBe(0);
  });

  it("is over when its reader leaves", async () => {
    const { server, app, reader } = await streaming();
    await reader.cancel();
    expect(visitsOf(app).all()).toEqual([]);
    await vi.waitFor(() => expect(server.hub.events.watcherCount("s1")).toBe(0));
  });

  it("is over with its worker, without a word of its own", async () => {
    const { server, app, next } = await streaming();
    server.hub.events.closeWorker("s1");
    expect(await next()).toEqual({ type: "worker_disconnected" });
    expect(await next()).toBeUndefined();
    expect(visitsOf(app).all()).toEqual([]);
  });

  it("is over when nobody can say what must be hidden in it, and its reader is told", async () => {
    const outputPolicy = async () => {
      throw new Error("policy down");
    };
    const { server, app, next } = await streaming({ outputPolicy });
    await server.hub.appendEvent("s1", "e");
    await expect(next()).rejects.toThrow("policy down");
    expect(visitsOf(app).all()).toEqual([]);
  });

  it("is over when its reader is slow to hear that it failed", async () => {
    const outputPolicy = vi
      .fn(async () => [])
      .mockResolvedValueOnce([])
      .mockRejectedValue(new Error("policy down"));
    const { server, app, next } = await streaming({ outputPolicy: outputPolicy as never });
    await server.hub.appendEvent("s1", "one");
    await settled();
    await server.hub.appendEvent("s1", "two");
    await settled();
    await ask(server, "PATCH", "/api/sessions/s1", hide, ALICE);
    await settled();
    expect((await next()).type).toBe("one");
    await expect(next()).rejects.toThrow("policy down");
    expect(visitsOf(app).all()).toEqual([]);
  });
});

it("whatever nobody can judge is asked about again, by a clock that nobody sets", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  onTestFinished(() => void vi.useRealTimers());
  const log = recording();
  const { server } = await scenario({ logger: log.logger });
  const socket = (await converse(server, "/ws/browser/s1/term", BOB)) as FakeSocket;
  await settled();
  const judged = vi.spyOn(SessionJudge.prototype, "judge").mockRejectedValue(new Error("away"));
  onTestFinished(() => judged.mockRestore());
  await vi.advanceTimersByTimeAsync((WITHDRAWN.every_s + 299) * 1000);
  expect(socket.closed).toBeUndefined();
  await vi.advanceTimersByTimeAsync(1000);
  expect(socket.closed).toMatchObject({ code: 4403 });
  expect(log.events("withdrawal_no_answer").at(-1)).toMatchObject({ session_id: "s1", again_in_s: null });
  await socket.leave();
});

describe("an answer", () => {
  /** What is made of what `answer` answers bob, who has asked in a scenario of its own. */
  async function answered(answer: (there: Awaited<ReturnType<typeof scenario>>) => Promise<Response>) {
    const there = await scenario();
    const principal = known("bob", ["operator"]);
    const visit = visitAt("reader", { params: { session_id: "s1" }, principal: { ...principal, tenant_id: "acme" } });
    const response = await guardedAnswer(there.app, visit, get("/"), () => answer(there));
    return { ...there, visit, response };
  }

  it("without a body is refused as well", async () => {
    const { response } = await answered(async ({ server }) => {
      await ask(server, "PATCH", "/api/sessions/s1", hide, ALICE);
      return new Response(null, { status: 204 });
    });
    expect(response.status).toBe(403);
  });

  it("waits for the verdict that is still to come, unless it is a refusal itself", async () => {
    const slowly = async ({ app }: Awaited<ReturnType<typeof scenario>>, status: number) => {
      const reads = vi.spyOn(SessionJudge.prototype, "judge").mockImplementationOnce(async () => {
        await settled();
        return CHANGED;
      });
      onTestFinished(() => reads.mockRestore());
      visitsOf(app).sessionChanged("s1");
      return new Response("{}", { status });
    };
    expect((await answered((there) => slowly(there, 200))).response.status).toBe(403);
    expect((await answered((there) => slowly(there, 404))).response.status).toBe(404);
  });

  it.each([null, "text"])("that is no stream is over once it is there: %j", async (body) => {
    const { app, response } = await answered(async () => new Response(body));
    expect(visitsOf(app).all()).toEqual([]);
    expect(await response.text()).toBe(body ?? "");
  });
});

describe("a socket", () => {
  it("that has ended may fail, and nobody is told", async () => {
    const { app } = await scenario();
    const talk = async (end: boolean) => {
      const visit = visitAt("terminal", { params: { worker_id: "s1" }, principal: known("bob", ["operator"]) });
      const handler = guardedSocket(app, visit, async () => {
        if (end) {
          visit.finish(CHANGED);
        }
        throw new Error("in the middle of something");
      });
      await handler(new FakeSocket(), new AbortController().signal);
    };
    await expect(talk(true)).resolves.toBeUndefined();
    await expect(talk(false)).rejects.toThrow("in the middle of something");
  });

  it("is told on by the server when it fails, as long as nobody has ended it", async () => {
    const { server, app } = await scenario();
    vi.spyOn(server.hub.resume.store, "create").mockRejectedValueOnce(new Error("store is down"));
    const socket = (await converse(server, "/ws/browser/s1/term", ALICE)) as FakeSocket;
    await expect(socket.leave()).rejects.toThrow("store is down");
    expect(visitsOf(app).all()).toEqual([]);
  });

  it.each([
    ["the session is hidden", [["PATCH", "/api/sessions/s1", hide]]],
    [
      "another has its place",
      [
        ["DELETE", "/api/sessions/s1", undefined],
        ["POST", "/api/sessions", { session_id: "s1", connector_type: "shell", auto_start: false, ...hide }],
      ],
    ],
  ] as const)("is not begun for somebody whose right ends while it is looked up: %s", async (_what, steps) => {
    const { server } = await scenario();
    const { authorization } = server.hub;
    const changed: number[] = [];
    const role = authorization.browserRole.bind(authorization);
    vi.spyOn(authorization, "browserRole").mockImplementationOnce(async (...asked) => {
      const found = await role(...asked);
      for (const [method, path, body] of steps) {
        const boss = headersOf({ subject: "boss", role: "admin", tenant: "acme" });
        changed.push((await ask(server, method, path, body, boss)).status);
      }
      return found;
    });
    const socket = (await converse(server, "/ws/browser/s1/term", BOB)) as FakeSocket;
    await settled();
    expect(Math.max(...changed)).toBeLessThan(300);
    expect(socket.closed).toEqual({ code: 4403, reason: ENDED.reason });
    expect(socket.received).toEqual([]);
    await socket.leave();
  });
});

it("nothing is looked after once the server stops", async () => {
  const { server, app } = await scenario();
  const stop = await server.app.start();
  await ask(
    server,
    "POST",
    "/worker/s1/hijack/acquire",
    {},
    headersOf({ subject: "boss", role: "admin", tenant: "acme" }),
  );
  expect(visitsOf(app).all()).toHaveLength(1);
  await stop();
  expect(visitsOf(app).all()).toEqual([]);
});
