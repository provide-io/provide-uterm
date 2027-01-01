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
import { serveGateways, testGateway } from "../testing/gateway.ts";
import { loadGolden } from "../testing/golden.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { ask, serve } from "../testing/served.ts";
import { handleApprovalRequest } from "./approval-routes.ts";
import { bootstrapServer } from "./bootstrap.ts";
import { handleHijackRequest } from "./hijack-routes.ts";

/** Open to anyone. */
const PUBLIC = ["GET /api/health", "GET /healthz", "GET /readyz"];

/** Open to anyone, and leads to a page that is not. */
const SHORT_LINK = ["GET /s/{session_id}"];

/** Open to anyone, for a server that was told where the frontend is. */
const FILES = ["GET /_terminal/{*path}", "HEAD /_terminal/{*path}"];

/** For somebody the server knows. */
const GUARDED = [
  "DELETE /api/fanout/groups/{group_id}",
  "DELETE /api/graphical-targets/{target_id}",
  "DELETE /api/keys/{key_id}",
  "DELETE /api/profiles/{profile_id}",
  "DELETE /api/sessions",
  "DELETE /api/sessions/{session_id}",
  "DELETE /api/sessions/{session_id}/webhooks/{webhook_id}",
  "DELETE /api/tunnels/{tunnel_id}/tokens",
  "GET /api/approvals",
  "GET /api/durability/capabilities",
  "GET /api/fanout/groups",
  "GET /api/graphical-targets",
  "GET /api/graphical-targets/{target_id}",
  "GET /api/keys",
  "GET /api/metrics",
  "GET /api/metrics/prometheus",
  "GET /api/previous-sessions",
  "GET /api/previous-sessions/{session_id}",
  "GET /api/profiles",
  "GET /api/profiles/{profile_id}",
  "GET /api/security-posture",
  "GET /api/sessions",
  "GET /api/sessions/{session_id}",
  "GET /api/sessions/{session_id}/events",
  "GET /api/sessions/{session_id}/events/stream",
  "GET /api/sessions/{session_id}/events/watch",
  "GET /api/sessions/{session_id}/recording",
  "GET /api/sessions/{session_id}/recording/download",
  "GET /api/sessions/{session_id}/recording/entries",
  "GET /api/sessions/{session_id}/snapshot",
  "GET /api/sessions/{session_id}/webhooks",
  "GET /app/",
  "GET /app/connect",
  "GET /app/inspect/{session_id}",
  "GET /app/operator/{session_id}",
  "GET /app/replay/{session_id}",
  "GET /app/session/{session_id}",
  "GET /auth/ticket",
  "GET /worker/{worker_id}/hijack/{hijack_id}/events",
  "GET /worker/{worker_id}/hijack/{hijack_id}/gui/screenshot",
  "GET /worker/{worker_id}/hijack/{hijack_id}/snapshot",
  "PATCH /api/previous-sessions/{session_id}",
  "PATCH /api/sessions/{session_id}",
  "POST /api/approvals/{request_id}/approve",
  "POST /api/approvals/{request_id}/reject",
  "POST /api/connect",
  "POST /api/fanout/groups",
  "POST /api/fanout/groups/{group_id}/grants",
  "POST /api/fanout/groups/{group_id}/send",
  "POST /api/graphical-targets",
  "POST /api/keys",
  "POST /api/pam-events",
  "POST /api/profiles",
  "POST /api/profiles/{profile_id}/connect",
  "POST /api/sessions",
  "POST /api/sessions/{session_id}/analyze",
  "POST /api/sessions/{session_id}/annotate",
  "POST /api/sessions/{session_id}/clear",
  "POST /api/sessions/{session_id}/connect",
  "POST /api/sessions/{session_id}/disconnect",
  "POST /api/sessions/{session_id}/mode",
  "POST /api/sessions/{session_id}/restart",
  "POST /api/sessions/{session_id}/viewers/revoke",
  "POST /api/sessions/{session_id}/webhooks",
  "POST /api/tunnels",
  "POST /api/tunnels/{tunnel_id}/tokens/rotate",
  "POST /auth/ticket",
  "POST /worker/{worker_id}/disconnect_worker",
  "POST /worker/{worker_id}/gui/attach",
  "POST /worker/{worker_id}/hijack/acquire",
  "POST /worker/{worker_id}/hijack/{hijack_id}/gui/click",
  "POST /worker/{worker_id}/hijack/{hijack_id}/gui/drag",
  "POST /worker/{worker_id}/hijack/{hijack_id}/gui/key",
  "POST /worker/{worker_id}/hijack/{hijack_id}/gui/type",
  "POST /worker/{worker_id}/hijack/{hijack_id}/heartbeat",
  "POST /worker/{worker_id}/hijack/{hijack_id}/release",
  "POST /worker/{worker_id}/hijack/{hijack_id}/send",
  "POST /worker/{worker_id}/hijack/{hijack_id}/step",
  "POST /worker/{worker_id}/input_mode",
  "PUT /api/graphical-targets/{target_id}",
  "PUT /api/profiles/{profile_id}",
];

/** For somebody the server knows, where there are SSH gateways. */
const OF_GATEWAYS = [
  "DELETE /api/ssh-keys/{*fingerprint}",
  "GET /api/gateway/sessions",
  "GET /api/ssh-keys",
  "GET /app/ssh-keys",
  "POST /api/gateway/key",
  "POST /api/ssh-keys",
];

/** The paths that are upgraded, for somebody the server knows. */
const SOCKETS = [
  "WS /tunnel/{worker_id}",
  "WS /worker/{worker_id}/hijack/{hijack_id}/gui/vnc",
  "WS /ws/browser/{worker_id}/term",
  "WS /ws/worker/{worker_id}/term",
];

const { server: REFERENCE } = loadGolden<{ server: { method: string; path: string; status: number }[] }>(
  "routeaccess_golden.json",
);

function build() {
  return bootstrapServer({
    document: { auth: JWT_AUTH, sessions: [{ session_id: "s", visibility: "public", input_mode: "hijack" }] },
    frontendDir: import.meta.dirname,
  });
}

/** What each route answers when `headers` are all that says who is asking, by status. */
async function walk(headers: Record<string, string>, id = "s"): Promise<Map<number, string[]>> {
  const { app } = build();
  const seen = new Map<number, string[]>();
  const see = (status: number, route: string) => seen.set(status, [...(seen.get(status) ?? []), route].sort());
  for (const { method, template } of app.routes.filter((route) => route.method === "WS")) {
    const path = template.replace(/\{\*?\w+\}/g, id);
    const opened = await app.upgrade(new Request(`http://127.0.0.1${path}`, { headers }));
    see(opened instanceof Response ? opened.status : 101, `${method} ${template}`);
  }
  const plain = app.routes.filter((route) => route.method !== "WS");
  for (const template of new Set(plain.map((route) => route.template))) {
    for (const method of HTTP_METHODS) {
      const path = template.replace(/\{\*?\w+\}/g, id);
      const { status } = await app.handle(new Request(`http://127.0.0.1${path}`, { method, headers }), "127.0.0.1");
      see(status, `${method} ${template}`);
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
    expect(seen.get(302)).toEqual(SHORT_LINK);
    expect(seen.get(401)).toEqual([...GUARDED, ...SOCKETS]);
    // The other methods of the same paths.
    expect([...seen.keys()].sort()).toEqual([200, 302, 401, 404, 405]);
    // Files, of which there is none by that name.
    expect(seen.get(404)).toEqual(FILES);
  });

  it("gets from every route here what the reference gives it there", async () => {
    const reference = new Map(REFERENCE.map(({ method, path, status }) => [`${method} ${path}`, status]));
    const seen = await walk({});
    const answered = [...seen].flatMap(([status, routes]) => routes.map((route) => [route, status] as const));
    for (const { method, template } of build().app.routes) {
      const route = `${method} ${template}`;
      const there = route.replace("HEAD", "GET").replace("{*", "{");
      // One the reference does not have is nobody's until somebody decides otherwise.
      expect(new Map(answered).get(route), route).toBe(reference.get(there) ?? 401);
    }
  });

  it("finds what is about SSH keys only where there are gateways, and has no use of it", async () => {
    const { app } = serveGateways([testGateway()]);
    const others = new Set(build().app.routes.map(({ method, template }) => `${method} ${template}`));
    const added = app.routes.filter(({ method, template }) => !others.has(`${method} ${template}`));
    expect(added.map(({ method, template }) => `${method} ${template}`).sort()).toEqual(OF_GATEWAYS);
    for (const { method, template } of added) {
      const path = template.replace(/\{\*?\w+\}/g, "x");
      const { status } = await app.handle(new Request(`http://127.0.0.1${path}`, { method }));
      expect([template, status]).toEqual([template, 401]);
    }
  });

  it("cannot speak to a socket's path in plain HTTP, whoever it is", async () => {
    const { app } = bootstrapServer({ document: { auth: JWT_AUTH } });
    const answer = await app.handle(new Request("http://127.0.0.1/ws/browser/s/term"));
    expect(answer.status).toBe(404);
  });

  it("is not told whether an id is well formed", async () => {
    const seen = await walk({}, "not%20an%20id");
    expect(seen.get(401)).toEqual([...GUARDED, ...SOCKETS]);
    expect(seen.get(422)).toEqual(SHORT_LINK);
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

  it.each(GUARDED.filter((route) => /\/hijack\/(?!.*\/gui\/)|\/input_mode|\/approvals/.test(route)))(
    "ask who is calling: %s",
    async (route) => {
      const [method, template] = route.split(" ") as [string, string];
      const path = template.replace(/\{\w+\}/g, "abc");
      expect(await ask(method, path)).toBe(401);
      expect(await ask(method === "GET" ? "POST" : "GET", path)).toBe(405);
    },
  );

  it("know their verbs", async () => {
    expect(await ask("POST", "/worker/s/hijack/abc/steal")).toBe(404);
    expect(await ask("POST", "/worker/s/hijack/steal")).toBe(404);
    expect(await ask("POST", "/worker/s/disconnect_worker")).toBeUndefined();
    expect(await ask("POST", "/worker/s")).toBeUndefined();
  });
});

describe("a session whose name is not in ASCII", () => {
  const S = encodeURIComponent("café_端末");

  it.each([
    ["POST", `/worker/${S}/hijack/acquire`, 409],
    ["POST", `/worker/${S}/input_mode`, 422],
    ["POST", `/worker/${S}/disconnect_worker`, 404],
    ["POST", `/api/sessions/${S}/viewers/revoke`, 200],
    ["GET", `/api/sessions/${S}`, 200],
    ["GET", `/api/sessions/${S}/snapshot`, 200],
    // Two segments in one, and a name that is none.
    ["POST", "/worker/a%2Fb/hijack/acquire", 422],
    ["POST", "/worker/a.b/disconnect_worker", 422],
    ["POST", "/worker/%FF/input_mode", 422],
    ["GET", "/api/sessions/a%2Fb", 422],
    ["GET", "/api/sessions/%FF", 422],
  ])("is reached by it: %s %s", async (method, path, status) => {
    const server = serve([{ session_id: "café_端末" }]);
    expect((await ask(server, method, path, method === "GET" ? undefined : {})).status).toBe(status);
  });
});
