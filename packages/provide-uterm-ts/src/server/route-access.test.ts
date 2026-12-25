//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a caller without credentials gets from every route there is.
 *
 * The lists are written out on purpose. A route that is new, that gained a
 * method, or that lost its check fails here until somebody has looked at it
 * and entered it.
 */

import { describe, expect, it } from "vitest";
import { HTTP_METHODS } from "../api-routes/index.ts";
import { anonymousPrincipal } from "../serverauth/index.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { handleApprovalRequest } from "./approval-routes.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { handleHijackRequest } from "./hijack-routes.ts";
import { SERVER_ROUTES } from "./server-routes.ts";

/** Open to anyone. */
const PUBLIC = ["GET /api/health", "GET /healthz", "GET /readyz"];

/** For somebody the server knows. */
const GUARDED = [
  "GET /api/approvals",
  "GET /api/sessions",
  "GET /api/sessions/{session_id}",
  "GET /api/sessions/{session_id}/recording",
  "GET /api/sessions/{session_id}/recording/download",
  "GET /api/sessions/{session_id}/recording/entries",
  "GET /api/sessions/{session_id}/snapshot",
  "GET /worker/{worker_id}/hijack/{hijack_id}/snapshot",
  "POST /api/approvals/{request_id}/approve",
  "POST /api/approvals/{request_id}/reject",
  "POST /api/sessions/{session_id}/mode",
  "POST /api/sessions/{session_id}/viewers/revoke",
  "POST /worker/{worker_id}/hijack/acquire",
  "POST /worker/{worker_id}/hijack/{hijack_id}/heartbeat",
  "POST /worker/{worker_id}/hijack/{hijack_id}/release",
  "POST /worker/{worker_id}/hijack/{hijack_id}/send",
  "POST /worker/{worker_id}/hijack/{hijack_id}/step",
  "POST /worker/{worker_id}/input_mode",
];

/** What each route answers when `headers` are all that says who is asking, by status. */
async function walk(headers: Record<string, string>, id = "s"): Promise<Map<number, string[]>> {
  const { app } = bootstrapServer({
    document: { auth: JWT_AUTH, sessions: [{ session_id: "s", visibility: "public", input_mode: "hijack" }] },
  });
  const seen = new Map<number, string[]>();
  for (const template of new Set(SERVER_ROUTES.map((route) => route.template))) {
    for (const method of HTTP_METHODS) {
      const path = template.replace(/\{\w+\}/g, id);
      const { status } = await app.handle(new Request(`http://127.0.0.1${path}`, { method, headers }));
      seen.set(status, [...(seen.get(status) ?? []), `${method} ${template}`].sort());
    }
  }
  return seen;
}

describe("a caller nobody knows", () => {
  it.each([
    ["no credentials", {}],
    ["a token that is none", { Authorization: "Bearer nobody" }],
    ["the word of a proxy", { "X-Uterm-Principal": "root", "X-Uterm-Role": "admin" }],
  ])("gets what is public with %s, and a 401 from everything else", async (_name, headers) => {
    const seen = await walk(headers);
    expect(seen.get(200)).toEqual(PUBLIC);
    expect(seen.get(401)).toEqual(GUARDED);
    // The other methods of the same paths.
    expect([...seen.keys()].sort()).toEqual([200, 401, 405]);
  });

  it("is not told whether an id is well formed", async () => {
    const seen = await walk({}, "not%20an%20id");
    expect(seen.get(401)).toEqual(GUARDED);
    expect(seen.get(422)).toBeUndefined();
  });
});

describe("the hub's own routes, mounted without the server's gate", () => {
  const { hub, registry } = bootstrapServer({ document: { auth: JWT_AUTH, sessions: [{ session_id: "s" }] } });
  const principal = anonymousPrincipal();

  async function ask(method: string, path: string): Promise<number | undefined> {
    const deps = { hub, registry, principal, authenticated: false };
    const answer =
      (await handleHijackRequest(new Request(`http://127.0.0.1${path}`, { method }), deps)) ??
      (await handleApprovalRequest(method, path, deps));
    return answer?.status;
  }

  it.each(GUARDED.filter((route) => /\/worker\/|\/approvals/.test(route)))("ask who is calling: %s", async (route) => {
    const [method, template] = route.split(" ") as [string, string];
    const path = template.replace(/\{\w+\}/g, "abc");
    expect(await ask(method, path)).toBe(401);
    expect(await ask(method === "GET" ? "POST" : "GET", path)).toBe(405);
  });

  it("know their verbs", async () => {
    expect(await ask("POST", "/worker/s/hijack/abc/steal")).toBe(404);
    expect(await ask("POST", "/worker/s/hijack/steal")).toBe(404);
    expect(await ask("POST", "/worker/s/disconnect_worker")).toBeUndefined();
    expect(await ask("POST", "/worker/s")).toBeUndefined();
  });
});
