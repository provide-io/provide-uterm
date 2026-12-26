//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who says what runs on the server's own machine: an admin of the whole server, at every door. */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeAll, describe, expect, it, onTestFinished } from "vitest";
import { registerConnector, ShellSessionConnector } from "../connectors/index.ts";
import { ADMIN, ask, bearer, OPERATOR, serve } from "../testing/served.ts";
import { as, CAROL, sharing } from "../testing/sharing.ts";
import { LOCAL_AUTHORIZATION } from "./authorization-provider.ts";
import { Authorization } from "./authorization-service.ts";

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
