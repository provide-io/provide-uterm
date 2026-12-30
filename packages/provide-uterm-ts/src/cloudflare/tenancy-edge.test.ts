//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Sessions belong to a tenant: what the Worker answers out of the registry, by the corpus `tenantaccess`. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Edge } from "../testing/cf-edge.ts";
import { type Asked, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { PEOPLE, TENANTS, tokenOf } from "../testing/cf-tenancy.ts";
import { must } from "../testing/golden.ts";
import { sdkLogs } from "../testing/sdk-logs.ts";

beforeEach(stubWorkerd);
afterEach(() => void vi.unstubAllGlobals());

const REFUSED = "tenant_id is server-assigned and cannot be supplied";

/** A deployment with the sessions of the corpus, each of them a tunnel. */
function fleet(): Edge {
  const edge = new Edge();
  for (const session of TENANTS.sessions) {
    const secret = { issued_ip: "192.0.2.1", connector_config: { host: "192.0.2.2" } };
    edge.kv.entries.set(
      `session:${session.session_id}`,
      JSON.stringify({ ...session, ...secret, tunnel_type: "terminal", lifecycle_state: "running" }),
    );
  }
  return edge;
}

const as = async (person: string, asked: Asked = {}): Promise<Asked> => ({ ...asked, token: await tokenOf(person) });

describe("the listing", () => {
  it.each(PEOPLE)("has what is within reach, and what is for everybody without its people: %s", async (person) => {
    const { listed, owners } = must(TENANTS.lists[person], person);
    const response = await fleet().ask("/api/sessions", await as(person));
    const sessions = (await response.json()) as Array<Record<string, unknown>>;
    expect(sessions.map(({ session_id }) => session_id).sort()).toEqual(listed);
    expect(Object.fromEntries(sessions.map(({ session_id, owner }) => [session_id, owner]))).toEqual(owners);
    const tenant = TENANTS.people[person]?.tenant ?? null;
    for (const { session_id: id, tenant_id, issued_ip, connector_config } of sessions) {
      const own = person === "root" || String(id).startsWith(tenant === null ? "nobodys" : `${tenant}s`);
      expect([id, tenant_id, issued_ip, connector_config]).toEqual([
        id,
        own && String(id).startsWith("acmes") ? "acme" : null,
        ...(own ? ["192.0.2.1", { host: "192.0.2.2" }] : [undefined, undefined]),
      ]);
    }
  });
});

describe("a session that its object says is not there", () => {
  it("is listed no more for whoever may delete it, and stays for everybody else", async () => {
    for (const person of PEOPLE) {
      const edge = fleet();
      edge.answer = async () => Response.json({ error: "not_found" }, { status: 404 });
      const response = await edge.ask("/api/sessions/acmes-private", await as(person, { method: "DELETE" }));
      const isTheirs = ["alice of acme", "boss of acme", "root"].includes(person);
      const status = isTheirs || edge.asked.length > 0 ? 404 : 403;
      expect([person, response.status, edge.kv.entries.has("session:acmes-private")]).toEqual([
        person,
        status,
        !isTheirs,
      ]);
    }
  });
});

describe("everything at once", () => {
  const everything = { method: "DELETE", body: { filter: {} } };

  it.each(PEOPLE)("is what is within reach: %s", async (person) => {
    const { bulk_delete, deleted } = must(TENANTS.lists[person], person);
    const edge = fleet();
    const response = await edge.ask("/api/sessions", await as(person, everything));
    expect(response.status).toBe(bulk_delete);
    expect(edge.asked.map(({ name }) => name).sort()).toEqual(deleted);
  });

  it("is of what is in that state too, and of what nobody can read for an admin of all", async () => {
    const edge = fleet();
    edge.kv.entries.set("session:broken", "{");
    const deletedBy = async (person: string, filter: object) => {
      edge.kv.entries.set("session:idle", JSON.stringify({ tenant_id: "acme", lifecycle_state: "stopped" }));
      await edge.ask("/api/sessions", await as(person, { method: "DELETE", body: { filter } }));
      return edge.asked.splice(0).map(({ name }) => name);
    };
    expect(await deletedBy("boss of acme", { state: "stopped" })).toEqual(["idle"]);
    expect(await deletedBy("boss of globex", { state: "stopped" })).toEqual([]);
    expect(await deletedBy("root", { state: "stopped" })).toEqual(["idle"]);
    expect(await deletedBy("boss of acme", {})).not.toContain("broken");
    expect(await deletedBy("root", {})).toContain("broken");
  });
});

describe("what somebody makes", () => {
  // The Worker makes no sessions by themselves, and a change of one is its object's.
  const made = TENANTS.makes.filter(({ method, path }) => method !== "PATCH" && path !== "/api/sessions");
  const PROFILE = { profile_id: "p", connector_type: "ssh", visibility: "shared" };

  const profileOf = (person: string): string => {
    const { subject, tenant } = must(TENANTS.people[person], person);
    return JSON.stringify({ ...PROFILE, owner: subject, tenant_id: tenant });
  };

  it.each(made.map((row) => [`${row.method} ${row.path}`, row] as const))(
    "is of its tenant: %s",
    async (_name, row) => {
      const { method, tenant_id: tenants } = row;
      const path = row.path.replace("{profile_id}", "p");
      for (const [person, tenant] of Object.entries(tenants ?? { "alice of acme": "acme" })) {
        const edge = new Edge();
        edge.kv.entries.set("profile:p", profileOf(person));
        const body = { ...row.body, tenant_id: tenant };
        const refused = await edge.ask(path, await as(person, { method, body }));
        const said = (await refused.json()) as { error?: string; detail?: string };
        expect([refused.status, said.error ?? said.detail]).toEqual([row.refused.status, REFUSED]);
        expect(edge.kv.entries.size).toBe(1);

        expect((await edge.ask(path, await as(person, { method, body: row.body }))).status).toBe(200);
        const stored = [...edge.kv.entries.values()].at(-1) as string;
        expect([person, JSON.parse(stored).tenant_id]).toEqual([person, tenant]);
      }
    },
  );
});

describe("whoever may only watch", () => {
  const MAKES = ["/api/connect", "/api/tunnels", "/api/profiles", "/api/profiles/p/connect"];

  it.each(MAKES)("makes nothing, unless they are the admin of a session: %s", async (path) => {
    const edge = new Edge();
    const profile = { profile_id: "p", owner: "vic", tenant_id: null, connector_type: "ssh", visibility: "private" };
    edge.kv.entries.set("profile:p", JSON.stringify(profile));
    const asked = { method: "POST", body: {} };
    const refused = await edge.ask(path, { ...asked, token: await tokenFor("vic", ["viewer"]) });
    expect([refused.status, edge.kv.entries.size]).toEqual([403, 1]);
    const one = await tokenFor("vic", ["admin"], { admin_session_scope: "s1" });
    expect((await edge.ask(path, { ...asked, token: one })).status).toBe(200);
    expect(edge.kv.entries.size).toBe(2);
  });
});

describe("a profile", () => {
  it.each(TENANTS.profiles.map((row) => [row.visibility, row] as const))("that is %s", async (visibility, row) => {
    const profile = { profile_id: "p", owner: "alice", tenant_id: "acme", visibility, connector_type: "ssh" };
    const answerTo = async (person: string, method: string, path: string): Promise<[number, string]> => {
      const edge = new Edge();
      edge.kv.entries.set("profile:p", JSON.stringify(profile));
      const body = method === "GET" ? {} : { body: {} };
      const response = await edge.ask(path, await as(person, { method, ...body }));
      return [response.status, await response.text()];
    };
    for (const [door, answers] of Object.entries(row.answers)) {
      const [method, template] = door.split(" ") as [string, string];
      for (const person of PEOPLE) {
        const verdict = must(answers[person], person);
        const [status, body] = await answerTo(person, method, template.replace("{profile_id}", "p"));
        const [, unknown] = await answerTo(person, method, template.replace("{profile_id}", "q"));
        const found = status === 404 && body === unknown.replace("profile: q", "profile: p") ? "not there" : status;
        expect([door, person, found]).toEqual([door, person, verdict === "refused" ? 403 : verdict]);
      }
    }
    for (const person of PEOPLE) {
      const [, body] = await answerTo(person, "GET", "/api/profiles");
      expect([person, JSON.parse(body).length === 1]).toEqual([person, row.listed[person]]);
    }
  });
});

describe("a login on a host", () => {
  const there = { session_id: "pam-alice-7", owner: "alice", tenant_id: "acme", visibility: "operator" };

  it.each(TENANTS.logins.map((row) => [`${row.event} by ${row.by}`, row] as const))(
    "is another's when it is of another tenant: %s",
    async (_name, { by, event, status, there: stays }) => {
      const edge = new Edge();
      edge.kv.entries.set("session:pam-alice-7", JSON.stringify(there));
      const body = { event, username: "alice", tty: "pts/7" };
      const response = await edge.ask("/api/pam-events", await as(by, { method: "POST", body }));
      expect(response.status).toBe(status);
      expect(edge.kv.entries.size).toBe(stays ? 1 : 0);
      if (status === 409) {
        expect(await response.json()).toEqual({ error: "session already exists: pam-alice-7" });
      }
      if (status !== 200) {
        expect(edge.kv.session("pam-alice-7")).toEqual(there);
      }
    },
  );

  it("is written over when nobody can read what is there, and not while the registry is down", async () => {
    vi.spyOn(console, "error").mockImplementation(() => undefined);
    const edge = new Edge();
    edge.kv.entries.set("session:pam-alice-7", "{");
    const body = { event: "open", username: "alice", tty: "pts/7" };
    const asked = await as("alice of globex", { method: "POST", body });
    expect((await edge.ask("/api/pam-events", asked)).status).toBe(200);
    expect(edge.kv.session("pam-alice-7")).toMatchObject({ tenant_id: "globex" });
    edge.kv.broken = true;
    for (const event of ["open", "close"]) {
      expect(await edge.told("/api/pam-events", { ...asked, body: { ...body, event } })).toEqual([
        503,
        { error: "registry_unavailable" },
      ]);
    }
  });

  it("is told to its object first, and is none if that cannot be", async () => {
    const warn = sdkLogs();
    const edge = new Edge();
    const body = { event: "open", username: "alice", tty: "pts/7" };
    const asked = await as("alice of globex", { method: "POST", body });
    edge.answer = async (request) => {
      expect(new URL(request.url).pathname).toBe("/_internal/tunnel-invite/pam-alice-7/login");
      expect(await request.json()).toMatchObject({ tenant_id: "globex", owner: "alice", visibility: "operator" });
      expect(edge.kv.entries.size).toBe(0);
      return Response.json({ ok: true });
    };
    expect((await edge.ask("/api/pam-events", asked)).status).toBe(200);
    expect(edge.kv.entries.size).toBe(1);
    edge.kv.entries.clear();
    for (const answer of [
      async () => new Response(null, { status: 404 }),
      async () => {
        throw new Error("gone");
      },
    ]) {
      edge.answer = answer;
      expect(await edge.told("/api/pam-events", asked)).toEqual([503, { error: "session_unreachable" }]);
      expect(edge.kv.entries.size).toBe(0);
    }
    delete edge.env.SESSION_RUNTIME;
    expect((await edge.ask("/api/pam-events", asked)).status).toBe(503);
    // Only the thrown error is logged. An absent binding and a 404 are normal unavailability.
    expect(warn).toMatchObject([
      { name: "provide.uterm.cloudflare", level: "WARN", message: "worker_login_notification_failed", error: "Error" },
    ]);
    expect(JSON.stringify(warn)).not.toMatch(/alice|gone/);
  });

  it("stays of its tenant when an admin of all reports it again", async () => {
    const edge = new Edge();
    edge.kv.entries.set("session:pam-alice-7", JSON.stringify(there));
    const body = { event: "open", username: "alice", tty: "pts/7" };
    await edge.ask("/api/pam-events", await as("root", { method: "POST", body }));
    expect(edge.kv.session("pam-alice-7")).toMatchObject({ tenant_id: "acme" });
  });
});

describe("a tunnel's tokens", () => {
  const doors = TENANTS.doors.filter(({ path }) => path.startsWith("/api/tunnels/"));

  it.each(doors.map((door) => [`${door.method} ${door.path}`, door] as const))("%s", async (_name, door) => {
    for (const { session_id: id } of TENANTS.sessions) {
      for (const person of PEOPLE) {
        const edge = fleet();
        const told = async (tunnel: string) =>
          await edge.told(door.path.replace("{tunnel_id}", tunnel), await as(person, { method: door.method }));
        const verdict = must(door.answers[id]?.[person], person);
        const wanted = { "not there": await told("nowhere"), refused: [403, { error: "forbidden" }] };
        const found = await told(id);
        expect([person, id, found]).toEqual([
          person,
          id,
          typeof verdict === "number" ? [200, expect.anything()] : wanted[verdict],
        ]);
      }
    }
  });
});

describe("a shell", () => {
  it("reaches the whole deployment, so that an admin of a tenant has none", async () => {
    const edge = new Edge();
    const connect = { method: "POST", body: { connector_type: "ushell" } };
    expect((await edge.ask("/api/connect", await as("boss of acme", connect))).status).toBe(403);
    expect((await edge.ask("/api/connect", await as("root", connect))).status).toBe(200);
    expect(await edge.told("/api/sessions", await as("boss of acme"))).toEqual([200, []]);
    expect(await edge.told("/api/sessions", await as("root"))).toMatchObject([200, [{ connector_type: "ushell" }]]);
  });
});
