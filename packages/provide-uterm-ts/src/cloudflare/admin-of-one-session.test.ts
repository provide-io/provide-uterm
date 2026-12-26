//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** An issuer can confine the admin role to one session, and is taken at its word. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Edge } from "../testing/cf-edge.ts";
import { type Asked, Deployment, stubWorkerd, tokenFor } from "../testing/cf-session.ts";

beforeEach(stubWorkerd);
afterEach(() => void vi.unstubAllGlobals());

const PRIVATE = { visibility: "private", owner: "alice" };

/** Somebody who is an admin of one session only. */
const confined = async (scope: unknown = "s1", roles = ["admin"]): Promise<Asked> => ({
  token: await tokenFor("eve", roles, { admin_session_scope: scope }),
});

/** A session with a worker. */
async function session(id: string, entry: Record<string, unknown> = PRIVATE): Promise<Deployment> {
  const app = new Deployment(id);
  app.register(entry, id);
  await app.connect(`/ws/worker/${id}/term`, { token: app.env.WORKER_BEARER_TOKEN as string });
  return app;
}

/** The role that somebody has in a session for everybody. */
async function roleIn(id: string, who: Asked): Promise<unknown> {
  const app = await session(id, { visibility: "public", owner: "alice" });
  const browser = await app.connect(`/ws/browser/${id}/term`, who);
  return browser.take().find(({ type }) => type === "hello")?.role;
}

describe("an admin of one session", () => {
  it("is one there", async () => {
    const app = await session("s1");
    const who = await confined();
    expect(await roleIn("s1", who)).toBe("admin");
    expect((await app.ask("/worker/s1/hijack/acquire", { method: "POST", body: {}, ...who })).status).toBe(200);
    expect((await app.ask("/api/sessions/s1", { method: "PATCH", body: { tags: ["x"] }, ...who })).status).toBe(200);
  });

  it("is none anywhere else", async () => {
    const app = await session("s2");
    const who = await confined();
    expect(await roleIn("s2", who)).toBe("viewer");
    expect((await app.ask("/api/sessions/s2", who)).status).toBe(403);
    expect((await app.ask("/worker/s2/hijack/acquire", { method: "POST", body: {}, ...who })).status).toBe(403);
    expect((await app.ask("/api/sessions/s2", { method: "DELETE", ...who })).status).toBe(403);
  });

  it("is said where the deployment has it said", async () => {
    const app = new Deployment("s2", { JWT_ADMIN_SESSION_SCOPE_CLAIM: "custom.only" });
    app.register(PRIVATE, "s2");
    const may = async (claims: Record<string, unknown>) =>
      (await app.ask("/api/sessions/s2", { token: await tokenFor("eve", ["admin"], claims) })).status;
    expect(await may({ custom: { only: "s1" } })).toBe(403);
    expect(await may({ custom: { only: "s2" } })).toBe(200);
    expect(await may({ custom: { only: null } })).toBe(401);
    expect(await may({ admin_session_scope: "s1" })).toBe(200);
  });

  it("keeps the other roles, and gets none by it", async () => {
    expect(await roleIn("s2", await confined("s1", ["operator", "admin"]))).toBe("operator");
    expect(await roleIn("s1", await confined("s1", ["viewer"]))).toBe("viewer");
  });

  it("finds that one in the listing, and deletes no others at once", async () => {
    const edge = new Edge();
    for (const id of ["s1", "s2", "ushell-1"]) {
      edge.kv.entries.set(`session:${id}`, JSON.stringify({ session_id: id, ...PRIVATE }));
    }
    expect(await edge.told("/api/sessions", await confined())).toMatchObject([200, [{ session_id: "s1" }]]);
    expect(await edge.told("/api/sessions", await confined("ushell-1"))).toEqual([200, []]);
    const everything = { method: "DELETE", body: { filter: {} } };
    expect((await edge.ask("/api/sessions", { ...everything, ...(await confined()) })).status).toBe(403);
    expect(edge.kv.entries.size).toBe(3);
  });

  it.each([
    ["s1", 200],
    ["s2", 403],
  ])("ends the links of that tunnel only: %s", async (id, status) => {
    const edge = new Edge();
    edge.kv.entries.set(`session:${id}`, JSON.stringify({ session_id: id, tunnel_type: "terminal", ...PRIVATE }));
    const response = await edge.ask(`/api/tunnels/${id}/tokens`, { method: "DELETE", ...(await confined()) });
    expect(response.status).toBe(status);
  });

  it("has nothing of a shell, even of that one", async () => {
    const who = await confined("ushell-1");
    const app = new Deployment("ushell-1");
    expect((await app.upgrade("/ws/browser/ushell-1/term", who)).status).toBe(403);
    expect((await app.ask("/api/sessions/ushell-1", who)).status).toBe(403);
    const shell = { method: "POST", body: { connector_type: "ushell" } };
    expect((await new Edge().ask("/api/connect", { ...shell, ...who })).status).toBe(403);
  });

  it.each(["", " ", null, 1, ["s1"], "a b", "a/b", "a".repeat(129), "s1\n/"])(
    "is nobody when it cannot be read which session: %j",
    async (scope) => {
      const who = await confined(scope);
      expect((await (await session("s1")).ask("/api/sessions/s1", who)).status).toBe(401);
      expect((await new Edge().ask("/api/sessions", who)).status).toBe(401);
    },
  );
});
