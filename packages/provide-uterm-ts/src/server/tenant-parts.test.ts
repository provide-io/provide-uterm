//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who has which part in a session that is running, by the tenant they are of. */

import { describe, expect, it } from "vitest";
import { must } from "../testing/golden.ts";
import { ask, converse, NOW, serve } from "../testing/served.ts";
import { built, follow, HEADER_AUTH } from "../testing/sharing.ts";
import { type FakeSocket, joinWorker, settled } from "../testing/socket-harness.ts";
import { ASKING, asPerson, SESSIONS, TENANTS } from "../testing/tenants.ts";
import { tunnelsOf } from "./tunnels.ts";

const [PRIVATE, , PUBLIC, NOBODYS] = SESSIONS.map(({ session_id }) => session_id) as [string, string, string, string];
const LEASE = "00000000-0000-0000-0000-000000000000";

function served(document: Record<string, unknown> = {}, sessions: readonly Record<string, unknown>[] = SESSIONS) {
  return serve(
    sessions.map((entry) => ({ ...entry, presence: true })),
    { ...HEADER_AUTH, ...document },
  );
}

type Served = ReturnType<typeof served>;

/** What `who` is answered who asks for a socket at `path` and gets none. */
async function unopened({ app }: Served, path: string, who: string) {
  const answer = await app.upgrade(new Request(`http://127.0.0.1${path}`, { headers: asPerson(who) }));
  return answer instanceof Response ? { status: answer.status, body: await answer.text() } : undefined;
}

/** A browser of `who` at a session. */
async function browser(server: Served, sessionId: string, who: string): Promise<FakeSocket> {
  const socket = (await converse(server, `/ws/browser/${sessionId}/term`, asPerson(who))) as FakeSocket;
  await settled();
  return socket;
}

/** What it was told first: who it is there, or why it is not. */
async function greeted(server: Served, sessionId: string, who: string) {
  const refused = await unopened(server, `/ws/browser/${sessionId}/term`, who);
  if (refused !== undefined) {
    return refused;
  }
  const socket = await browser(server, sessionId, who);
  const [hello] = socket.of("hello");
  await socket.leave();
  return hello === undefined ? socket.closed : { role: hello.role, presence: hello.presence_enabled === true };
}

describe("the sockets of a session", () => {
  const { sockets, adhoc, connections } = TENANTS;
  const [terminal, console] = [must(sockets[0], "the terminal"), must(sockets[1], "the console")];

  it.each(sockets.slice(2))("$path: is for the program that runs the session", async ({ path, answers }) => {
    const server = served();
    for (const [sessionId, whose] of Object.entries(answers)) {
      await joinWorker(server.hub, sessionId);
      const door = path.replace("{worker_id}", sessionId);
      for (const who of ASKING) {
        expect([sessionId, who, await unopened(server, door, who)]).toEqual([sessionId, who, whose[who]]);
      }
    }
  });

  it.each(Object.entries(terminal.answers))("%s: the terminal", async (sessionId, answers) => {
    const server = served();
    await joinWorker(server.hub, sessionId);
    for (const who of ASKING) {
      expect([who, await greeted(server, sessionId, who)]).toEqual([who, answers[who]]);
    }
  });

  it.each(Object.entries(console.answers))("%s: the console", async (sessionId, answers) => {
    const server = served();
    await joinWorker(server.hub, sessionId);
    for (const who of ASKING) {
      const path = `/worker/${sessionId}/hijack/${LEASE}/gui/vnc`;
      const socket = (await converse(server, path, asPerson(who))) as FakeSocket;
      await settled();
      expect([who, socket.closed]).toEqual([who, answers[who]]);
    }
  });

  it.each(Object.entries(adhoc))("at a worker nobody described, watched by others: %s", async (observers, roles) => {
    const auth = { ...HEADER_AUTH.auth, allow_adhoc_browser_observers: observers === "true" };
    const server = served({ auth });
    await joinWorker(server.hub, "adhoc");
    for (const who of ASKING) {
      const hello = await greeted(server, "adhoc", who);
      expect([who, hello !== undefined && "role" in hello ? hello.role : null]).toEqual([who, roles[who]]);
    }
  });

  it("offers whoever is of a tenant no part in a worker nobody described", async () => {
    const server = served({ auth: { ...HEADER_AUTH.auth, allow_adhoc_browser_observers: true } });
    await joinWorker(server.hub, "adhoc");
    expect(await greeted(server, "adhoc", "boss of acme")).toEqual({ role: "viewer", presence: false });
    expect(await greeted(server, "adhoc", "alice of none")).toEqual({ role: "operator", presence: true });
  });

  it.each(connections)("count for $first and $second each: refused $refused", async ({ first, second, refused }) => {
    const server = served({ max_connections_per_principal: 1 });
    await browser(server, PUBLIC, first);
    const hello = await greeted(server, PUBLIC, second);
    expect(hello !== undefined && "code" in hello).toBe(refused);
  });
});

describe("whoever only watches a public session", () => {
  /** A public session with its owner in it, and somebody of another tenant. */
  async function watched() {
    const server = served();
    const worker = await joinWorker(server.hub, PUBLIC);
    const owner = await browser(server, PUBLIC, "alice of acme");
    const stranger = await browser(server, PUBLIC, "alice of globex");
    return { server, worker, owner, stranger };
  }

  it("sees the terminal, and nobody who is in it", async () => {
    const { server, worker, owner, stranger } = await watched();
    owner.news();
    stranger.news();
    const second = await browser(server, PUBLIC, "bob of acme");
    await owner.say({ type: "presence_update", scroll_line: 3 });
    await worker.type("prompt$ ");
    expect(owner.received.filter(({ type }) => String(type).startsWith("presence")).length).toBeGreaterThan(0);
    await second.leave();
    await settled();
    expect(owner.of("presence_leave")).toHaveLength(1);
    expect(stranger.received.map(({ type }) => type)).toEqual(["data"]);
  });

  it.each(Object.entries(TENANTS.frames))("gets %s: %s", async (type, reaches) => {
    const { server, owner, stranger } = await watched();
    owner.news();
    stranger.news();
    await server.hub.router.broadcast(PUBLIC, { type, screen: "", cols: 80, rows: 25 });
    await settled();
    expect([owner.of(type).length, stranger.of(type).length]).toEqual([1, reaches ? 1 : 0]);
  });

  it("is not seen in it either, whatever it says", async () => {
    const { owner, stranger } = await watched();
    owner.news();
    await stranger.say({ type: "presence_update", scroll_line: 3 });
    await stranger.say({ type: "queued_input", keys: "ls" });
    await stranger.say({ type: "control_request" });
    await stranger.leave();
    await settled();
    expect(owner.received).toEqual([]);
    expect(stranger.closed).toBeUndefined();
  });

  it("hears nothing of a command that waits to be approved", async () => {
    const { server, owner, stranger } = await watched();
    owner.news();
    stranger.news();
    const held = must(server.hub.approvals.add(waiting("held", [PUBLIC])), "a held command");
    await server.hub.approvalFlow.announce(held);
    expect(owner.received).toHaveLength(1);
    expect(stranger.received).toEqual([]);
  });
});

describe("the events of a public session", () => {
  const { session_id, written, insiders } = TENANTS.events;
  const types = new Set(written.map(({ type }) => type));

  /** What each way to read them brings `who`, when all of `written` has come. */
  async function read(who: string) {
    const server = served();
    await joinWorker(server.hub, session_id);
    const at = `http://127.0.0.1/api/sessions/${session_id}/events`;
    const get = (path: string) => server.app.handle(new Request(`${at}${path}`, { headers: asPerson(who) }));
    const watching = get("/watch?timeout_ms=100");
    const streamed = ((await get("/stream")).body as ReadableStream<Uint8Array>).getReader();
    await settled();
    for (const { type, data } of written) {
      await server.hub.appendEvent(session_id, type, structuredClone(data));
    }
    await server.hub.appendEvent(session_id, "last", {});
    const lines: Record<string, unknown>[] = [];
    while (lines.at(-1)?.type !== "last") {
      const { value } = await streamed.read();
      lines.push(JSON.parse(new TextDecoder().decode(value).slice("data: ".length)));
    }
    await streamed.cancel();
    const ways = [await (await get("")).json(), (await (await watching).json()).events, lines];
    return ways.map((events: { type: string; data: unknown }[]) =>
      events.filter(({ type }) => types.has(type)).map(({ type, data }) => ({ type, data })),
    );
  }

  it.each(ASKING)("as %s reads them", async (who) => {
    const expected = insiders.includes(who)
      ? written.map(({ type, data }) => ({ type, data }))
      : written.flatMap(({ type, watching }) => (watching === null ? [] : [{ type, data: watching }]));
    expect(await read(who)).toEqual([expected, expected, expected]);
  });
});

/** A command that waits, for one session or for a group of them. */
function waiting(id: string, sessions: readonly string[]) {
  const isFanout = sessions.length > 1;
  return {
    id,
    workerId: isFanout ? "" : (sessions[0] as string),
    submitterId: "alice",
    submitterTenantId: "acme",
    command: "reboot",
    status: "pending" as const,
    createdAt: NOW,
    expiresAt: NOW + 60,
    isFanout,
    ...(isFanout ? { workerIds: [...sessions] } : {}),
  };
}

describe("the commands that wait to be approved", () => {
  const { waiting: held, people } = TENANTS.approvals;

  it.each(Object.entries(people))("%s sees and decides about those of their tenant", async (who, { sees, rejects }) => {
    const server = served();
    for (const [id, sessions] of Object.entries(held)) {
      server.hub.approvals.add(waiting(id, sessions));
    }
    const listed = await ask(server, "GET", "/api/approvals", undefined, asPerson(who));
    const ids = listed.status === 403 ? "refused" : listed.body.map((one: { id: string }) => one.id).sort();
    expect(ids).toEqual(sees);
    const unknown = await ask(server, "POST", "/api/approvals/unknown/reject", {}, asPerson(who));
    const got: Record<string, string | number> = {};
    for (const id of Object.keys(held)) {
      const answer = await ask(server, "POST", `/api/approvals/${encodeURIComponent(id)}/reject`, {}, asPerson(who));
      const isUnknown = answer.status === unknown.status && JSON.stringify(answer) === JSON.stringify(unknown);
      got[id] = answer.status === 403 ? "refused" : isUnknown ? "not there" : answer.status;
    }
    expect(got).toEqual(rejects);
  });

  it("are shown to a browser of an admin whose tenant they are of", async () => {
    const server = served();
    for (const id of [PRIVATE, NOBODYS]) {
      await joinWorker(server.hub, id);
    }
    server.hub.approvals.add(waiting("one", [PRIVATE]));
    server.hub.approvals.add(waiting("both", [PRIVATE, NOBODYS]));
    const shown = async (who: string) =>
      (await browser(server, PRIVATE, who)).of("approval_pending").map(({ request_id }) => request_id);
    expect(await shown("boss of acme")).toEqual(["one"]);
    expect(await shown("root")).toEqual(["one", "both"]);
    expect(await shown("alice of acme")).toEqual([]);
  });
});

describe("groups for a fan-out", () => {
  const { made, seen } = TENANTS.groups;

  it.each(made)("by $by, of $members: $status", async ({ by, members, status, error }) => {
    const body = { name: "g", worker_ids: members };
    const answer = await ask(served(), "POST", "/api/fanout/groups", body, asPerson(by));
    expect([answer.status, answer.body.error ?? null]).toEqual([status, error]);
  });

  it.each(Object.entries(seen))("made by boss of acme and granted to ann, for %s", async (who, expected) => {
    const server = served();
    const boss = asPerson("boss of acme");
    const body = { name: "g", worker_ids: [PRIVATE] };
    const { group_id } = (await ask(server, "POST", "/api/fanout/groups", body, boss)).body;
    const at = `/api/fanout/groups/${group_id}`;
    expect((await ask(server, "POST", `${at}/grants`, { grantee: "ann" }, boss)).status).toBe(204);
    const headers = asPerson(who);
    expect({
      lists: (await ask(server, "GET", "/api/fanout/groups", undefined, headers)).body.length === 1,
      sends: (await ask(server, "POST", `${at}/send`, { data: "x" }, headers)).status,
      grants: (await ask(server, "POST", `${at}/grants`, { grantee: "eve" }, headers)).status,
      deletes: (await ask(server, "DELETE", at, undefined, headers)).status,
    }).toEqual(expected);
  });
});

describe("who may end a lease", () => {
  it.each(TENANTS.leases)("of $held_by: $released_by, with a link $link: $status", async (row) => {
    const { server, app } = built(() => served());
    const grant = tunnelsOf(app).open(PRIVATE, { type: "terminal", ttlS: 60, clientAddress: undefined });
    const { held } = await follow(server, `/s/${PRIVATE}?invite=${grant.controlInvite}`);
    await joinWorker(server.hub, PRIVATE);
    const at = `/worker/${PRIVATE}/hijack`;
    const holder = { ...asPerson(row.held_by), ...(row.held_by === "alice of globex" ? held : {}) };
    const lease = await ask(server, "POST", `${at}/acquire`, { lease_s: 60 }, holder);
    expect(lease.status).toBe(200);
    const headers = { ...asPerson(row.released_by), ...(row.link ? held : {}) };
    const answer = await ask(server, "POST", `${at}/${lease.body.hijack_id}/release`, {}, headers);
    expect(answer.status).toBe(row.status);
  });
});
