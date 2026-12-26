//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who says what runs on the server's own machine: an admin of the whole server, at every door. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeAll, describe, expect, it, onTestFinished, vi } from "vitest";
import { registerConnector, ShellSessionConnector } from "../connectors/index.ts";
import { encodeJwt } from "../serverauth/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_SECRET } from "../testing/jwt-auth.ts";
import { ADMIN, ask, bearer, NOW, OPERATOR, serve } from "../testing/served.ts";
import { as, built, CAROL, follow, sharing } from "../testing/sharing.ts";
import { type AuthorizationProvider, LOCAL_AUTHORIZATION } from "./authorization-provider.ts";
import { Authorization } from "./authorization-service.ts";
import { tunnelsOf } from "./tunnels.ts";

const REFUSED = { status: 403, body: { detail: "only an admin of the server may run programs on it" } };
const OTHERS = {
  "an operator": OPERATOR,
  "an admin of a tenant": bearer("tess", ["admin"], "acme"),
};
const KINDS = ["pty", "pty_capture"];

beforeAll(() => {
  // What they run is of no interest here.
  for (const kind of KINDS) {
    registerConnector(kind, (id, name) => new ShellSessionConnector(id, name, {}));
  }
});

function build(sessions: object[] = []) {
  const directory = mkdtempSync(join(tmpdir(), "uterm-programs-"));
  onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
  return serve(sessions as never, { profiles: { directory } });
}

describe.each(KINDS)("a session of the kind %s", (connector_type) => {
  it.each(Object.entries(OTHERS))("is not made by %s, whatever else is asked", async (_who, headers) => {
    const server = build();
    for (const [path, body] of [
      ["/api/sessions", { session_id: "s1", connector_type }],
      ["/api/sessions", { session_id: "s1", connector_type: ` ${connector_type} `, connector_config: 7, tenant_id: 7 }],
      ["/api/connect", { connector_type }],
      ["/api/connect", { connector_type: ` ${connector_type}\n`, tenant_id: 7 }],
      ["/api/profiles", { connector_type }],
      ["/api/profiles", { connector_type, port: "x", tenant_id: 7 }],
    ] as const) {
      expect([path, await ask(server, "POST", path, body, headers)]).toEqual([path, REFUSED]);
    }
    expect((await ask(server, "GET", "/api/sessions")).body).toEqual([]);
  });

  it("is made by an admin of the server", async () => {
    const server = build();
    expect((await ask(server, "POST", "/api/sessions", { session_id: "s1", connector_type }, ADMIN)).status).toBe(200);
    expect((await ask(server, "POST", "/api/connect", { connector_type }, ADMIN)).status).toBe(200);
    // No profile is of that kind, as nobody could say in one what to run.
    expect((await ask(server, "POST", "/api/profiles", { connector_type }, ADMIN)).status).toBe(422);
    await server.runtimes.stopAll();
  });

  it.each([
    ["its owner", "olga", null, OPERATOR],
    ["an admin of its tenant", "x", "acme", OTHERS["an admin of a tenant"]],
  ])("is not told by %s what to run, and is theirs otherwise", async (_who, owner, tenant_id, headers) => {
    const server = build([{ session_id: "s1", owner, tenant_id, connector_type, connector_config: { command: "a" } }]);
    for (const body of [
      { connector_config: { command: "b" } },
      { connector_config: null },
      { display_name: "x", connector_config: {}, tenant_id: 7 },
    ]) {
      expect(await ask(server, "PATCH", "/api/sessions/s1", body, headers)).toEqual(REFUSED);
    }
    expect(server.registry.definition("s1")).toMatchObject({ connector_config: { command: "a" } });
    expect((await ask(server, "PATCH", "/api/sessions/s1", { display_name: "mine" }, headers)).status).toBe(200);
    expect((await ask(server, "POST", "/api/sessions/s1/restart", {}, headers)).status).toBe(200);
    expect((await ask(server, "GET", "/api/sessions/s1", undefined, headers)).body.display_name).toBe("mine");
    const change = { connector_config: { command: "b" } };
    expect((await ask(server, "PATCH", "/api/sessions/s1", change, ADMIN)).status).toBe(200);
    expect(server.registry.definition("s1")).toMatchObject({ connector_config: { command: "b" } });
    await server.runtimes.stopAll();
  });

  it("can be shared by a link, which says nothing of what runs", async () => {
    const { server, links } = await sharing({}, {}, { connector_type });
    const change = { connector_config: {} };
    expect((await ask(server, "GET", "/api/sessions/s1", undefined, links.control)).status).toBe(200);
    expect((await ask(server, "PATCH", "/api/sessions/s1", change, links.control)).status).toBe(403);
    const both = { ...as("olga", "operator"), ...links.control };
    expect((await ask(server, "POST", "/api/sessions", { session_id: "s2", connector_type }, both)).status).toBe(403);
    expect((await ask(server, "PATCH", "/api/sessions/s1", change, CAROL)).status).toBe(200);
  });

  it("is not opened to anybody by a policy engine, which can close it", async () => {
    const person = (role: string, more = {}) => ({
      subject_id: "p",
      roles: new Set([role]),
      scopes: new Set<string>(),
      claims: {},
      tenant_id: null,
      admin_session_scope: null,
      ...more,
    });
    const judged = (isAdmin: boolean) => {
      const engine = Object.assign(Object.create(LOCAL_AUTHORIZATION), { isAdmin: async () => isAdmin });
      return (caller: ReturnType<typeof person>, kind = connector_type) =>
        new Authorization(engine).canRunPrograms(caller as never, kind);
    };
    expect(await judged(true)(person("admin"))).toBe(true);
    expect(await judged(true)(person("operator"))).toBe(false);
    expect(await judged(true)(person("admin", { tenant_id: "acme" }))).toBe(false);
    expect(await judged(true)(person("admin", { admin_session_scope: "s1" }))).toBe(false);
    expect(await judged(true)(person("admin", { link: person("admin") }))).toBe(false);
    expect(await judged(false)(person("admin"))).toBe(false);
    expect(await judged(false)(person("viewer"), "shell")).toBe(true);
  });
});

interface Door {
  method: string;
  path: string;
  body: Record<string, unknown> | null;
  answers: Answers;
  engine_says_yes: Answers;
}

/** By kind and person. */
type Answers = Record<string, Record<string, { status: number; detail?: string }>>;

const {
  kinds: SHOWN,
  configs: CONFIGS,
  people: PEOPLE,
  doors: DOORS,
} = loadGolden<{
  kinds: string[];
  configs: Record<string, Record<string, unknown>>;
  people: Record<string, { claims: Record<string, unknown> | null; link: boolean }>;
  doors: Door[];
}>("hostprograms_golden.json");

/** A policy engine to which everybody may do everything. */
const YES = new Proxy({} as AuthorizationProvider, {
  get: (_all, name) => async () => (name === "browserRole" ? "admin" : true),
});

describe.each([
  ["the local rules", "answers"],
  ["an engine that says yes", "engine_says_yes"],
] as const)("what everybody is answered under %s", (_rules, answers) => {
  const everybody = SHOWN.flatMap((kind) => Object.keys(PEOPLE).map((who) => [kind, who] as const));

  it.each(everybody)("about a session of the kind %s: %s", async (kind, who) => {
    const theirs = `their-${kind}`;
    const filled = (value: unknown): unknown =>
      value === "{config}" ? CONFIGS[kind] : typeof value === "string" ? value.replace("{kind}", kind) : value;
    const { claims, link } = PEOPLE[who] as (typeof PEOPLE)[string];
    const { server, app } = built(() =>
      build([
        {
          session_id: theirs,
          connector_type: kind,
          connector_config: CONFIGS[kind],
          owner: "alice",
          tenant_id: "acme",
          visibility: "public",
        },
      ]),
    );
    onTestFinished(() => server.runtimes.stopAll());
    if (answers === "engine_says_yes") {
      vi.spyOn(server.hub, "authorization", "get").mockReturnValue(new Authorization(YES));
    }
    const { controlInvite } = tunnelsOf(app).open(theirs, { type: "terminal", ttlS: 600, clientAddress: undefined });
    const { held } = await follow(server, `/s/${theirs}?invite=${controlInvite}`);
    const headers: Record<string, string> = link ? { ...held } : {};
    if (claims !== null) {
      const named = Object.entries(claims).map(([name, value]) => [name, value === "{the session}" ? theirs : value]);
      const rest = { iss: "provide-uterm", aud: "provide-uterm-server", iat: NOW, exp: NOW + 600 };
      headers.authorization = `Bearer ${encodeJwt({ ...rest, ...Object.fromEntries(named) }, JWT_SECRET)}`;
    }
    for (const { method, path, body, [answers]: wanted } of DOORS) {
      const sent = body && Object.fromEntries(Object.entries(body).map(([name, value]) => [name, filled(value)]));
      const answer = await ask(server, method, path.replace("{kind}", kind), sent ?? undefined, headers);
      const refused = answer.status === 401 || answer.status === 403 ? { detail: answer.body.detail } : {};
      const about = `${method} ${path} ${JSON.stringify(body)}`;
      expect({ status: answer.status, ...refused }, about).toEqual(wanted[kind]?.[who]);
    }
  });
});
