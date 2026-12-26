//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who may have to do with a `ushell` session: admins, whoever owns it and whatever its links say. */

import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeAll, beforeEach, describe, expect, it, onTestFinished } from "vitest";
import { registerConnector, ShellSessionConnector } from "../connectors/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { ask, bearer, NOW, serve } from "../testing/served.ts";
import { as, CAROL, roleOf, sharing } from "../testing/sharing.ts";

interface Rows {
  requests: { method: string; path: string; body: unknown }[];
  cases: {
    link: "share" | "control" | null;
    who: Record<string, string>;
    role: string | null;
    statuses: number[];
    listed: string[] | null;
    profiles: string[] | null;
  }[];
}

const { ushell: ROWS } = loadGolden<{ ushell: Rows }>("security_requests_golden.json");
const USHELL = { connector_type: "ushell", visibility: "public" };
const HERS = { profile_id: "p1", owner: "alice", name: "hers", visibility: "shared", created_at: NOW, updated_at: NOW };

let directory: string;

beforeAll(() => {
  // What it does is of no interest here.
  registerConnector("ushell", (id, name, config) => new ShellSessionConnector(id, name, config));
});

beforeEach(() => {
  directory = mkdtempSync(join(tmpdir(), "uterm-ushell-"));
  onTestFinished(() => rmSync(directory, { recursive: true, force: true }));
});

const shared = () => {
  writeFileSync(join(directory, "profiles.json"), JSON.stringify([{ ...HERS, connector_type: "ushell" }]));
  return sharing({ profiles: { directory } }, {}, USHELL);
};

describe("a session of the server's own shell", () => {
  it.each(ROWS.cases)("is nobody's but an admin's: $link, $who", async ({ link, who, ...expected }) => {
    const statuses: number[] = [];
    for (const { method, path, body } of ROWS.requests) {
      const { server, links } = await shared();
      let asked = path;
      if (path.includes("{lease}")) {
        const lease = await ask(server, "POST", "/worker/s1/hijack/acquire", {}, CAROL);
        asked = asked.replace("{lease}", lease.body.hijack_id);
      }
      const headers = { ...who, ...(link === null ? {} : links[link]) };
      statuses.push((await ask(server, method, asked, body ?? undefined, headers)).status);
    }
    const { server, links } = await shared();
    const headers = { ...who, ...(link === null ? {} : links[link]) };
    const listed = async (what: string, id: string) => {
      const { status, body } = await ask(server, "GET", `/api/${what}`, undefined, headers);
      return status === 200 ? body.map((one: Record<string, unknown>) => one[id]).sort() : null;
    };
    expect({
      statuses,
      listed: await listed("sessions", "session_id"),
      profiles: await listed("profiles", "profile_id"),
      role: await roleOf(server, "s1", headers),
    }).toEqual(expected);
  });

  it("is not an admin's whose role is for one session", async () => {
    const server = serve([{ session_id: "s1", ...USHELL }]);
    const held = bearer("root", ["admin"], undefined, "session:s1");
    expect((await ask(server, "GET", "/api/sessions/s1", undefined, held)).status).not.toBe(200);
    expect((await ask(server, "GET", "/api/sessions/s1")).status).toBe(200);
  });

  it("is refused before a body of it is looked at", async () => {
    const { server } = await shared();
    const asked = { session_id: "s 3", connector_type: " ushell " };
    expect(await ask(server, "POST", "/api/sessions", asked, as("bob", "operator"))).toEqual({
      status: 403,
      body: { detail: "insufficient privileges" },
    });
    expect((await ask(server, "POST", "/api/sessions", asked, CAROL)).status).toBe(422);
  });
});
