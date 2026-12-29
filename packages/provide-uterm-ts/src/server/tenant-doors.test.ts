//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who reaches which session and which profile by plain requests, by the tenant they are of. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { must } from "../testing/golden.ts";
import { type Answer, ask, serve } from "../testing/served.ts";
import { built, HEADER_AUTH } from "../testing/sharing.ts";
import { ASKING, asPerson, SESSIONS, TENANTS } from "../testing/tenants.ts";
import { tunnelsOf } from "./tunnels.ts";

const HOME = mkdtempSync(join(tmpdir(), "uterm-tenants-"));
afterAll(() => rmSync(HOME, { recursive: true }));

const IDS = SESSIONS.map(({ session_id }) => session_id);
const TOKENS = "/api/tunnels/{tunnel_id}/tokens";

let homes = 0;

/** A server with the sessions of the corpus, or with none. */
function served(sessions: readonly Record<string, unknown>[] = SESSIONS) {
  homes += 1;
  const home = join(HOME, `${homes}`);
  const document = {
    ...HEADER_AUTH,
    profiles: { directory: join(home, "profiles") },
    recording: { directory: join(home, "recordings") },
    rest_acquire_rate_limit_per_sec: 1000,
  };
  return built(() => serve(sessions, document));
}

/** What the corpus calls an answer about `id`, when `unknown` is that about an id that there is not. */
function said({ status, body }: Answer, id: string, unknown: { status: number; body: unknown }) {
  if (status === unknown.status && JSON.stringify(body).replaceAll(id, "*") === JSON.stringify(unknown.body)) {
    return "not there";
  }
  return status === 403 ? "refused" : "let in";
}

/** `answers` of the corpus, whose number is a status of its own server. */
const wanted = (answers: Readonly<Record<string, string | number>>) =>
  Object.fromEntries(Object.entries(answers).map(([who, one]) => [who, typeof one === "number" ? "let in" : one]));

const { doors, lists, makes, profiles } = TENANTS;

describe("a session's doors", () => {
  /** What everybody gets, asking in the order of the corpus on a server of their own. */
  async function walk(who: string) {
    const { server, app } = served();
    for (const id of IDS) {
      tunnelsOf(app).open(id, { type: "terminal", ttlS: 3600, clientAddress: undefined });
    }
    const got = new Map<string, unknown>();
    for (const { method, path, body, unknown } of doors) {
      for (const id of IDS) {
        const at = path
          .replace(/\{(session_id|worker_id|tunnel_id)\}/, id)
          .replace("{hijack_id}", "00000000-0000-0000-0000-000000000000")
          .replace("{webhook_id}", "hook-1");
        const answer = await openedBy(server, method, at, body, asPerson(who));
        const held = path === TOKENS && tunnelsOf(app).typeOf(id) === undefined;
        got.set(`${method} ${path} ${id}`, held ? "let in" : said(answer, id, unknown));
      }
    }
    return got;
  }

  /** The answer, or how a stream or a page begins. */
  async function openedBy(
    server: ReturnType<typeof served>["server"],
    method: string,
    path: string,
    body: unknown,
    headers: Record<string, string>,
  ): Promise<Answer> {
    const sent = body === null ? {} : { body: JSON.stringify(body) };
    const response = await server.app.handle(new Request(`http://127.0.0.1${path}`, { method, headers, ...sent }));
    const { status } = response;
    if (response.headers.get("content-type")?.startsWith("application/json")) {
      return { status, body: await response.json() };
    }
    await response.body?.cancel();
    return { status, body: null };
  }

  it("are all in the corpus", () => expect(doors).toHaveLength(42));

  it.each(ASKING)("open and stay shut for %s as in the reference", async (who) => {
    const got = await walk(who);
    const expected = doors.flatMap(({ method, path, answers }) =>
      IDS.map((id) => [`${method} ${path} ${id}`, wanted(must(answers[id], id))[who]] as const),
    );
    expect(Object.fromEntries(got)).toEqual(Object.fromEntries(expected));
  });
});

describe("what a list and a bulk delete reach", () => {
  it.each(Object.entries(lists))("%s", async (who, { listed, owners, tenants, bulk_delete, deleted }) => {
    const { server } = served();
    const records = async (
      headers: Record<string, string>,
    ): Promise<{ session_id: string; owner: string | null; tenant_id: string | null }[]> =>
      (await ask(server, "GET", "/api/sessions", undefined, headers)).body;
    const seen = await records(asPerson(who));
    expect(seen.map(({ session_id }) => session_id).sort()).toEqual(listed);
    expect(Object.fromEntries(seen.map(({ session_id, owner }) => [session_id, owner]))).toEqual(owners);
    expect(Object.fromEntries(seen.map(({ session_id, tenant_id }) => [session_id, tenant_id]))).toEqual(tenants);
    for (const { session_id, owner, tenant_id } of seen) {
      const { body } = await ask(server, "GET", `/api/sessions/${session_id}`, undefined, asPerson(who));
      expect([session_id, body.owner, body.tenant_id]).toEqual([session_id, owner, tenant_id]);
    }
    const { status } = await ask(server, "DELETE", "/api/sessions", { filter: {} }, asPerson(who));
    expect(status).toBe(bulk_delete);
    const left = (await records(asPerson("root"))).map(({ session_id }) => session_id);
    expect(IDS.filter((id) => !left.includes(id)).sort()).toEqual(deleted);
  });
});

describe("what a person makes", () => {
  const PROFILE = { name: "p", connector_type: "ssh", host: "192.0.2.1" };

  it.each(makes)("$method $path is of their tenant", async (row) => {
    const { method, path, body, refused, tenant_id } = row;
    for (const [who, tenant] of Object.entries(tenant_id ?? { "alice of acme": undefined })) {
      const headers = asPerson(who);
      const { server } = served(tenant_id === null ? SESSIONS : []);
      const profile = (await ask(server, "POST", "/api/profiles", PROFILE, headers)).body;
      const at = path.replace("{profile_id}", profile.profile_id);
      expect(await ask(server, method, at, { ...body, tenant_id: "acme" }, headers)).toEqual(refused);
      if (tenant !== undefined) {
        const made = (await ask(server, method, at, body, headers)).body;
        const id = made.session_id ?? made.tunnel_id;
        const kept =
          id === undefined ? made : (await ask(server, "GET", `/api/sessions/${id}`, undefined, headers)).body;
        expect([who, kept.tenant_id]).toEqual([who, tenant]);
      }
    }
  });
});

describe("a profile of alice of acme", () => {
  const BODIES: Record<string, unknown> = { PUT: { name: "renamed" }, POST: {} };

  it.each(profiles)("that is $visibility", async ({ visibility, listed, answers }) => {
    for (const who of ASKING) {
      const { server } = served([]);
      const mine = { name: "p", connector_type: "ssh", host: "192.0.2.1", visibility };
      const made = (await ask(server, "POST", "/api/profiles", mine, asPerson("alice of acme"))).body;
      const seen = (await ask(server, "GET", "/api/profiles", undefined, asPerson(who))).body;
      expect([who, seen.length === 1]).toEqual([who, listed[who]]);
      for (const door of ["GET", "PUT", "POST", "DELETE"]) {
        const [route, expected] = must(
          Object.entries(answers).find(([name]) => name.startsWith(door)),
          door,
        );
        const at = (id: string) => must(route.split(" ")[1], route).replace("{profile_id}", id);
        const unknown = await ask(server, door, at("profile-0"), BODIES[door], asPerson(who));
        const answer = await ask(server, door, at(made.profile_id), BODIES[door], asPerson(who));
        const told = { ...unknown, body: JSON.parse(JSON.stringify(unknown.body).replaceAll("profile-0", "*")) };
        expect([who, route, said(answer, made.profile_id, told)]).toEqual([who, route, wanted(expected)[who]]);
      }
    }
  });
});
