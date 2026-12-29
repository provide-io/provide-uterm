//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Sessions belong to a tenant: what a session's own object answers, by the corpus `tenantaccess`. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type Asked, Deployment, ORIGIN, stubWorkerd, WORKER_TOKEN } from "../testing/cf-session.ts";
import { type ByPerson, entryOf, PEOPLE, TENANTS, tokenOf, type Verdict } from "../testing/cf-tenancy.ts";
import { must } from "../testing/golden.ts";
import { hashToken } from "../tunnel/index.ts";
import {
  decodeJwt,
  defaultConfig,
  INVITE_REDEEM_HEADER,
  INVITE_REDEEM_PREFIX,
  INVITE_REDEEM_PROVENANCE,
  isAdminOf,
  type Principal,
  reaches,
  seenFromOutside,
  tenantOf,
} from "./index.ts";

beforeEach(stubWorkerd);
afterEach(() => void vi.unstubAllGlobals());

/** The deployment of a session of the corpus, or of one that nobody ever made. */
function deploy(id: string, more: object = {}): Deployment {
  const app = new Deployment(id);
  app.kv.entries.clear();
  if (TENANTS.sessions.some(({ session_id }) => session_id === id)) {
    app.register({ ...entryOf(id), ...more }, id);
  }
  return app;
}

const LEASE = "0b8bdf36-2d2f-4a60-9f0e-000000000000";
const doorNamed = (method: string, path: string) =>
  must(
    TENANTS.doors.find((door) => door.method === method && door.path === path),
    path,
  );

/** For whoever may see it. */
const READ = doorNamed("GET", "/api/sessions/{session_id}").answers;
/** For its owner and for admins. */
const CHANGE = doorNamed("POST", "/api/sessions/{session_id}/connect").answers;
/** For admins. */
const DRIVE = doorNamed("POST", "/worker/{worker_id}/hijack/acquire").answers;

/** Where the Worker lets others in than the hosted server does, whatever their tenant. */
const OTHERWISE: Readonly<Record<string, typeof CHANGE>> = {
  "DELETE /api/sessions/{session_id}": CHANGE,
  "POST /api/sessions/{session_id}/analyze": CHANGE,
  "POST /worker/{worker_id}/disconnect_worker": CHANGE,
  "GET /worker/{worker_id}/hijack/{hijack_id}/snapshot": DRIVE,
  "GET /worker/{worker_id}/hijack/{hijack_id}/events": DRIVE,
};

/** The Worker has no graphical sessions and no way to send viewers away, its pages say the same of every session, and it answers for tunnels itself. */
const DOORS = TENANTS.doors.filter(({ path }) => !/\/gui\/|^\/app\/|^\/api\/tunnels\/|\/viewers\/revoke$/.test(path));

describe("somebody's tenant", () => {
  it.each([
    [{}, undefined],
    [{ tenant_id: null }, undefined],
    [{ tenant_id: "" }, undefined],
    [{ tenant_id: "  " }, undefined],
    [{ tenant_id: " acme " }, "acme"],
    [{ tenant_id: 5 }, "5"],
    [null, undefined],
  ])("is what their token says: %j", async (claims, tenant) => {
    const jwt = { ...defaultConfig().jwt, jwks_url: "https://idp.example.test/jwks" };
    expect(tenantOf(claims, jwt)).toBe(tenant);
    const verified = { sub: "ann", roles: ["viewer"], ...claims };
    expect(await decodeJwt("a.b.c", jwt, { verify: async () => verified })).toEqual({
      subjectId: "ann",
      roles: ["viewer"],
      ...(tenant !== undefined && { tenantId: tenant }),
    });
  });

  it.each(["/acme", "a b", "-", ["acme", "globex"], { acme: 1 }])("is not one of any name: %j", (tenant_id) => {
    const { jwt } = defaultConfig();
    expect(() => tenantOf({ tenant_id }, jwt)).toThrow("invalid tenant_id claim");
    const other = { ...jwt, jwt_tenant_claim: "org" };
    expect(() => tenantOf({ org: tenant_id }, other)).toThrow("invalid org claim");
    expect(tenantOf({ tenant_id, org: "acme" }, other)).toBe("acme");
  });
});

describe("an admin", () => {
  const admin = (more: Partial<Principal> = {}): Principal => ({ subjectId: "ann", roles: ["admin"], ...more });
  const confined = (more: Partial<Principal> = {}) => admin({ roles: ["viewer"], adminOf: "s1", ...more });
  const may = (who: Principal, thing: Parameters<typeof reaches>[1]) => [reaches(who, thing), isAdminOf(who, thing)];

  it("of all has everything, and one of a tenant what is of that", () => {
    for (const thing of [{ tenant_id: "acme" }, { session_id: "s1" }, {}]) {
      expect(may(admin(), thing)).toEqual([true, true]);
    }
    expect(may(admin({ tenantId: "acme" }), { tenant_id: "acme" })).toEqual([true, true]);
    expect(may(admin({ tenantId: "globex" }), { tenant_id: "acme" })).toEqual([false, false]);
    expect(may(admin({ tenantId: "acme" }), {})).toEqual([false, false]);
  });

  it("of one session has that in any tenant, unless they are of one themselves", () => {
    expect(may(confined(), { session_id: "s1", tenant_id: "acme" })).toEqual([true, true]);
    expect(may(confined(), { session_id: "s2", tenant_id: "acme" })).toEqual([false, false]);
    expect(may(confined(), { session_id: "s2" })).toEqual([true, false]);
    expect(may(confined({ tenantId: "acme" }), { session_id: "s1", tenant_id: "acme" })).toEqual([true, true]);
    expect(may(confined({ tenantId: "globex" }), { session_id: "s1", tenant_id: "acme" })).toEqual([false, false]);
    // A profile is no session, and nobody is confined to it.
    expect(may(admin({ roles: [] }), {})).toEqual([true, false]);
    expect(may(admin({ roles: [] }), { tenant_id: "acme" })).toEqual([false, false]);
  });

  it("is nobody that a link was made for, whatever they are called", () => {
    expect(may(admin({ subjectId: "share:s1:x", roles: [] }), { session_id: "s1", tenant_id: "acme" })).toEqual([
      false,
      false,
    ]);
  });
});

describe("a session of a tenant", () => {
  it.each(DOORS.map((door) => [`${door.method} ${door.path}`, door] as const))("%s", async (name, door) => {
    const askAs = async (id: string, person: string): Promise<[number, string]> => {
      const path = door.path.replace(/\{(?:session|worker)_id\}/, id).replace(/\{\w+\}/, LEASE);
      const asked: Asked = { method: door.method, token: await tokenOf(person) };
      const response = await deploy(id).ask(path, door.body === null ? asked : { ...asked, body: door.body });
      return [response.status, (await response.text()).replaceAll(id, "*")];
    };
    const unknown: ByPerson<[number, string]> = {};
    for (const person of PEOPLE) {
      unknown[person] = await askAs("nowhere", person);
    }
    const wanted: Record<string, Verdict | string> = {};
    const found: Record<string, Verdict | string> = {};
    for (const [id, answers] of Object.entries(OTHERWISE[name] ?? door.answers)) {
      for (const person of PEOPLE) {
        const verdict = must(answers[person], person);
        const [status, body] = await askAs(id, person);
        const key = `${person} ${id}`;
        wanted[key] = typeof verdict === "number" ? "answered" : verdict;
        if (verdict === "not there") {
          found[key] =
            JSON.stringify([status, body]) === JSON.stringify(unknown[person]) ? verdict : `${status} ${body}`;
        } else {
          // Whoever may drive is told that the lease is not theirs, which there is none of.
          found[key] =
            status === 403 && !body.includes("not_hijack_owner")
              ? "refused"
              : status < 500 && status !== 401
                ? "answered"
                : `${status} ${body}`;
        }
      }
    }
    expect(found).toEqual(wanted);
  });

  const sockets = Object.entries(must(TENANTS.sockets[0], "the browser's socket").answers);

  it.each(sockets)("lets those watch who may, and those meet who are of its tenant: %s", async (id, answers) => {
    for (const person of PEOPLE) {
      const app = deploy(id, { presence: true });
      const { role, presence } = must(answers[person], person);
      const isThere = READ[id] !== undefined && must(READ[id][person], person) !== "not there";
      const response = await app.upgrade(`/ws/browser/${id}/term`, { token: await tokenOf(person) });
      expect([person, response.status]).toEqual([person, role === undefined ? (isThere ? 403 : 404) : 101]);
      if (role !== undefined && id !== "nowhere") {
        const frames = must(app.ctx.sockets.at(-1), "a socket").take();
        expect([person, frames[0]]).toMatchObject([person, { type: "hello", role, presence_enabled: presence }]);
        expect([person, frames.some(({ type }) => type === "presence_sync")]).toEqual([person, presence]);
      }
    }
  });

  it("is opened by its links to people of any tenant", async () => {
    const app = deploy("acmes-private", { control_token_hash: hashToken("control"), presence: true });
    const socket = await app.connect("/ws/browser/acmes-private/term", {
      token: await tokenOf("alice of globex"),
      headers: { Cookie: "uterm_tunnel_acmes-private=control" },
    });
    expect(socket.take()[0]).toMatchObject({ type: "hello", role: "admin", presence_enabled: true });
  });

  it("says to outsiders neither whose it is nor of which tenant", async () => {
    const app = deploy("acmes-public");
    const shown = async (person: string) =>
      await (await app.ask("/api/sessions/acmes-public", { token: await tokenOf(person) })).json();
    expect(await shown("vic of acme")).toMatchObject({ owner: "alice", tenant_id: "acme" });
    expect(await shown("alice of none")).toMatchObject({
      session_id: "acmes-public",
      owner: null,
      tenant_id: null,
      visibility: "public",
    });
  });

  it("stays of its tenant when the object sleeps, and in the registry", async () => {
    const app = deploy("acmes-private");
    await app.connect("/ws/worker/acmes-private/term", { token: WORKER_TOKEN });
    app.evict();
    app.kv.entries.clear();
    await app.ring();
    expect(app.kv.session("acmes-private")).toMatchObject({ owner: "alice", tenant_id: "acme" });
    const ask = async (person: string) =>
      (await app.ask("/api/sessions/acmes-private", { token: await tokenOf(person) })).status;
    expect([await ask("alice of acme"), await ask("alice of globex")]).toEqual([200, 404]);
  });

  it("is not given to another by a change", async () => {
    const response = await deploy("acmes-private").ask("/api/sessions/acmes-private", {
      method: "PATCH",
      token: await tokenOf("root"),
      body: { tenant_id: "globex", display_name: "x" },
    });
    expect([response.status, await response.json()]).toEqual([
      422,
      { error: "tenant_id is server-assigned and cannot be supplied" },
    ]);
  });
});

describe("a login's session", () => {
  const ID = "pam-alice-7";
  const login = (tenant_id: string | null) => ({
    ...{ session_id: ID, owner: "alice", tenant_id, visibility: "operator", display_name: "alice (pts/7)" },
    ...{ connector_type: "shell", created_at: 1, tags: ["pam"], connected: true, input_mode: "open" },
  });

  /** Tell the object of a login, as the Worker does, which then says it in the registry. */
  async function tell(app: Deployment, entry: ReturnType<typeof login>): Promise<number> {
    const asked = new Request(`${ORIGIN}${INVITE_REDEEM_PREFIX}${ID}/login`, {
      method: "POST",
      headers: { [INVITE_REDEEM_HEADER]: INVITE_REDEEM_PROVENANCE },
      body: JSON.stringify(entry),
    });
    const { status } = await app.runtime.fetch(asked);
    await app.ctx.settle();
    app.register(entry, ID);
    return status;
  }

  const seenBy = async (app: Deployment, person: string) => {
    const response = await app.ask(`/api/sessions/${ID}`, { token: await tokenOf(person) });
    return response.status === 200 ? ((await response.json()) as { tenant_id: unknown }).tenant_id : response.status;
  };

  it("has nothing in it of another tenant's that had the id before", async () => {
    const app = deploy(ID);
    expect(await tell(app, login("acme"))).toBe(200);
    expect([await seenBy(app, "alice of acme"), await seenBy(app, "alice of globex")]).toEqual(["acme", 404]);
    const worker = await app.connect(`/ws/worker/${ID}/term`, { token: WORKER_TOKEN });
    const browser = await app.connect(`/ws/browser/${ID}/term`, { token: await tokenOf("boss of acme") });
    await app.say(worker, { type: "snapshot", screen: "acme's" });
    await app.say(browser, { type: "hijack_request" });
    await app.ask(`/api/sessions/${ID}/mode`, {
      method: "POST",
      token: await tokenOf("boss of acme"),
      body: { input_mode: "open" },
    });

    // The same login again is the same session.
    expect(await tell(app, login("acme"))).toBe(200);
    expect(browser.closed).toEqual([]);

    expect(await tell(app, login("globex"))).toBe(200);
    expect([worker.closed, browser.closed]).toEqual([[expect.anything()], [expect.anything()]]);
    for (const table of ["session_events", "resume_tokens", "session_state", "webhooks"]) {
      expect([table, app.ctx.rows(table)]).toEqual([table, 0]);
    }
    const how = await app.ask(`/api/sessions/${ID}`, { token: await tokenOf("alice of globex") });
    expect(await how.json()).toMatchObject({ lifecycle_state: "stopped", connected: false });
    for (const after of [() => undefined, () => app.evict()]) {
      after();
      expect([await seenBy(app, "alice of acme"), await seenBy(app, "alice of globex")]).toEqual([404, "globex"]);
      const response = await app.ask(`/api/sessions/${ID}/events`, { token: await tokenOf("alice of globex") });
      expect(await response.json()).toMatchObject({ events: [] });
      const next = await app.connect(`/ws/browser/${ID}/term`, { token: await tokenOf("boss of globex") });
      expect(next.take()).toMatchObject([
        { type: "hello", input_mode: "hijack", worker_online: false },
        { type: "hijack_state", hijacked: false },
      ]);
    }
  });

  it("is known before the registry says so", async () => {
    const app = deploy(ID);
    app.kv.broken = true;
    // Its worker was sooner, and stays.
    const worker = await app.connect(`/ws/worker/${ID}/term`, { token: WORKER_TOKEN });
    expect(await tell(app, login("globex"))).toBe(200);
    expect(worker.closed).toEqual([]);
    // Nobody has asked for it yet, and it is known for good.
    app.evict();
    expect(await seenBy(app, "alice of globex")).toBe("globex");
  });

  it.each([
    ["acme", "globex", "no"],
    ["globex", "acme", "no"],
    ["acme", "globex", "before the login"],
    ["globex", "acme", "after the login"],
  ])("is a new one if the last was deleted: %s's and not %s's, the object slept: %s", async (tenant, other, slept) => {
    const app = deploy(ID);
    const link = { headers: { Cookie: `uterm_tunnel_${ID}=the-link` } };
    app.register({ ...login("acme"), share_token_hash: hashToken("the-link") }, ID);
    const before = await app.connect(`/ws/worker/${ID}/term`, { token: WORKER_TOKEN });
    await app.say(before, { type: "worker_hello", input_mode: "open" });
    await app.say(before, { type: "snapshot", screen: "of the last login" });
    const remove = async () =>
      (await app.ask(`/api/sessions/${ID}`, { method: "DELETE", token: await tokenOf("root") })).status;
    expect(await remove()).toBe(200);
    app.kv.entries.clear();

    // Nothing but a login ends that.
    app.register(login(tenant), ID);
    expect(await seenBy(app, "root")).toBe(404);
    expect((await app.upgrade(`/ws/worker/${ID}/term`, { token: WORKER_TOKEN })).status).toBe(404);
    if (slept === "before the login") {
      app.evict();
    }
    expect(await tell(app, login(tenant))).toBe(200);
    if (slept === "after the login") {
      app.evict();
    }

    const mine = { token: await tokenOf(`alice of ${tenant}`) };
    expect(await (await app.ask(`/api/sessions/${ID}`, mine)).json()).toMatchObject({
      ...{ owner: "alice", tenant_id: tenant, lifecycle_state: "stopped", input_mode: "hijack", connected: false },
    });
    expect(await (await app.ask(`/api/sessions/${ID}/events`, mine)).json()).toMatchObject({ events: [] });
    expect(await seenBy(app, `alice of ${other}`)).toBe(404);
    expect((await app.ask(`/api/sessions/${ID}`, link)).status).toBe(401);
    // What it says is put away again.
    const worker = await app.connect(`/ws/worker/${ID}/term`, { token: WORKER_TOKEN });
    await app.say(worker, { type: "snapshot", screen: "of this login" });
    app.evict();
    expect(await (await app.ask(`/api/sessions/${ID}`, mine)).json()).toMatchObject({ connected: true });
    const browser = await app.connect(`/ws/browser/${ID}/term`, mine);
    expect(browser.take()).toContainEqual(expect.objectContaining({ type: "snapshot", screen: "of this login" }));
    expect(await remove()).toBe(200);
    expect(await seenBy(app, "root")).toBe(404);
  });

  it("is not opened by the links of the last one", async () => {
    const app = deploy(ID);
    const link = { headers: { Cookie: `uterm_tunnel_${ID}=the-link` } };
    const acmes = { ...login("acme"), share_token_hash: hashToken("the-link") };
    app.register(acmes, ID);
    expect((await app.ask(`/api/sessions/${ID}`, link)).status).toBe(200);
    await tell(app, login("globex"));
    expect((await app.ask(`/api/sessions/${ID}`, link)).status).toBe(401);
  });

  it("is not written over the entry of the next one", async () => {
    const app = deploy(ID);
    await tell(app, login("acme"));
    const worker = await app.connect(`/ws/worker/${ID}/term`, { token: WORKER_TOKEN });
    app.register(login("globex"), ID);
    await app.hangUp(worker);
    await app.ring();
    expect(app.kv.session(ID)).toEqual(login("globex"));
  });
});

describe("a hijack", () => {
  const named = TENANTS.leases.map(
    (row) => [`${row.held_by}'s by ${row.released_by}${row.link ? " with a link" : ""}`, row] as const,
  );

  it.each(named)("is released by whoever took it, and by those who may change the session: %s", async (_name, row) => {
    const app = deploy("acmes-private", { control_token_hash: hashToken("control") });
    await app.connect("/ws/worker/acmes-private/term", { token: WORKER_TOKEN });
    const by = async (person: string, link: boolean): Promise<Asked> => ({
      method: "POST",
      token: await tokenOf(person),
      headers: link ? { Cookie: "uterm_tunnel_acmes-private=control" } : {},
      body: {},
    });
    const taken = await app.ask("/worker/acmes-private/hijack/acquire", await by(row.held_by, true));
    const { hijack_id: id } = (await taken.json()) as { hijack_id: string };
    const released = await app.ask(`/worker/acmes-private/hijack/${id}/release`, await by(row.released_by, row.link));
    expect(released.status).toBe(row.status);
  });
});

describe("what happens in a session for everybody", () => {
  const { session_id: ID, insiders, written } = TENANTS.events;

  function withEvents(): Deployment {
    const app = deploy(ID);
    for (const { type, data } of written) {
      app.store.appendEvent(ID, type, data as Record<string, unknown>);
    }
    return app;
  }

  const ASKED: Record<string, (body: string) => Array<{ type: string; data: object }>> = {
    events: (body) => JSON.parse(body).events,
    "events/watch": (body) => JSON.parse(body).events,
    "events/stream": (body) =>
      body
        .split("\n")
        .filter((line) => line.startsWith("data: "))
        .map((line) => JSON.parse(line.slice("data: ".length))),
  };

  it.each(Object.entries(ASKED))("is told to outsiders without the people: %s", async (path, read) => {
    const app = withEvents();
    for (const person of PEOPLE) {
      const response = await app.ask(`/api/sessions/${ID}/${path}`, { token: await tokenOf(person) });
      const found = read(await response.text()).map(({ type, data }) => ({ type, data }));
      const wanted = insiders.includes(person)
        ? written.map(({ type, data }) => ({ type, data }))
        : written.filter(({ watching }) => watching !== null).map(({ type, watching: data }) => ({ type, data }));
      expect([person, found]).toEqual([person, wanted]);
    }
  });

  it("is told past what is not for an outsider, however much that is", async () => {
    const app = deploy(ID);
    for (let n = 0; n < 5; n += 1) {
      app.store.appendEvent(ID, "approval_resolved", { n });
    }
    app.store.appendEvent(ID, "snapshot", { screen: "x" });
    app.store.appendEvent(ID, "approval_resolved", {});
    const token = await tokenOf("alice of none");
    const page = async (after: number) =>
      await (await app.ask(`/api/sessions/${ID}/events?limit=2&after_seq=${after}`, { token })).json();
    expect(await page(0)).toMatchObject({ events: [{ seq: 6 }], has_more: true, latest_seq: 7 });
    expect(await page(6)).toMatchObject({ events: [], has_more: false, latest_seq: 7 });
  });

  it.each(Object.entries(TENANTS.frames))("is or is not for an outsider's screen: %s", (type, shown) => {
    expect(seenFromOutside(type, {}) !== undefined).toBe(shown);
  });

  it("reaches an outsider's screen, and not who is there, also after a sleep", async () => {
    const app = deploy(ID, { presence: true });
    await app.connect(`/ws/worker/${ID}/term`, { token: WORKER_TOKEN });
    const join = async (person: string) =>
      await app.connect(`/ws/browser/${ID}/term`, { token: await tokenOf(person) });
    const outsider = await join("alice of globex");
    const admin = await join("root");
    admin.take();
    await app.say(admin, { type: "control_request" });
    expect(admin.takeTypes()).toContain("control_transfer");
    expect(outsider.takeTypes()).not.toContain("control_transfer");
    await app.hangUp(admin);
    const insider = await join("bob of acme");
    const isPresence = ({ type }: Record<string, unknown>) => String(type).startsWith("presence");
    expect(insider.take().filter(isPresence)).toMatchObject([{ type: "presence_sync", users: [] }]);
    outsider.take();
    // What an outsider says of itself, or asks of the others, is for nobody.
    for (const type of ["presence_update", "queued_input", "control_request"]) {
      await app.say(outsider, { type });
    }
    expect(insider.take()).toEqual([]);

    // Coming back gives nobody a part in the session that they did not have.
    const { resume_token: token } = await join("alice of globex").then((socket) => must(socket.take()[0], "a hello"));
    await app.say(outsider, { type: "resume", token });
    expect(outsider.take()).toMatchObject([{ type: "hello", presence_enabled: false, resumed: true }, {}]);

    app.evict();
    const [worker, out, inside] = app.ctx.sockets as [typeof outsider, typeof outsider, typeof outsider];
    // The first request after a sleep reads the registry again.
    await app.ask(`/api/sessions/${ID}`, { token: await tokenOf("root") });
    await app.say(inside, { type: "presence_update", typing: true });
    await app.say(inside, { type: "queued_input", data: "x" });
    await app.say(worker, "output");
    await app.say(worker, { type: "hijack_state", hijacked: true, owner: "ann" });
    expect(out.take()).toMatchObject([
      { type: "term", data: "output" },
      { type: "hijack_state", hijacked: true },
    ]);
    expect(inside.take()).toMatchObject([{}, { type: "hijack_state", owner: "ann" }]);
    await app.hangUp(out);
    expect(inside.take()).toEqual([]);
    await app.hangUp(inside);
  });
});
