//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Which of the Worker's routes are served without asking who is calling.
 *
 * A path that `publicRoute` does not name goes on to the routes that ask. The
 * lists are written out on purpose. A route that is new fails here until
 * somebody has looked at it and entered it.
 */

import { describe, expect, it } from "vitest";
import { API_ROUTE_REGISTRY, API_ROUTES } from "../api-routes/index.ts";
import { ENV, request } from "../testing/cf-session.ts";
import {
  browserSubjectForRequest,
  DO_ROUTE_PATTERNS,
  defaultConfig,
  dispatchApiRoute,
  extractWorkerId,
  handleRequest,
  PUBLIC_ROUTES,
  publicRoute,
  resolveSpaRoute,
  shareRoleForRequest,
} from "./index.ts";

/** Open to anyone: what each matches, and a path that it does. */
const PUBLIC = [
  ["^\\/api\\/health$", "/api/health"],
  ["^\\/assets\\/", "/assets/app.js"],
  ["^\\/[a-zA-Z0-9._/-]+\\.(?:html|css|js)$", "/index.html"],
];

/** The shared contract's, for somebody with a token. */
const API = [
  "DELETE /api/profiles/{profile_id}",
  "DELETE /api/sessions",
  "DELETE /api/sessions/{session_id}",
  "DELETE /api/sessions/{session_id}/webhooks/{webhook_id}",
  "DELETE /api/tunnels/{tunnel_id}/tokens",
  "GET /api/profiles",
  "GET /api/profiles/{profile_id}",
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
  "PATCH /api/sessions/{session_id}",
  "POST /api/connect",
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
  "POST /api/sessions/{session_id}/webhooks",
  "POST /api/tunnels",
  "POST /api/tunnels/{tunnel_id}/tokens/rotate",
  "PUT /api/profiles/{profile_id}",
];

/** A session's own, whose Durable Object asks. */
const PROXIED = [
  ["^\\/ws\\/browser\\/(?<worker_id>[\\p{L}\\p{Nd}\\p{Nl}_-]{1,200})\\/term$", "/ws/browser/s/term"],
  ["^\\/ws\\/worker\\/(?<worker_id>[\\p{L}\\p{Nd}\\p{Nl}_-]{1,200})\\/term$", "/ws/worker/s/term"],
  ["^\\/ws\\/raw\\/(?<worker_id>[\\p{L}\\p{Nd}\\p{Nl}_-]{1,200})\\/term$", "/ws/raw/s/term"],
  ["^\\/tunnel\\/(?<worker_id>[\\p{L}\\p{Nd}\\p{Nl}_-]{1,200})$", "/tunnel/s"],
  ["^\\/worker\\/(?<worker_id>[\\p{L}\\p{Nd}\\p{Nl}_-]{1,200})\\/hijack(?:\\/.*)?$", "/worker/s/hijack/acquire"],
  [
    "^\\/worker\\/(?<worker_id>[\\p{L}\\p{Nd}\\p{Nl}_-]{1,200})\\/(?:input_mode|disconnect_worker)$",
    "/worker/s/input_mode",
  ],
];

/** The Worker's own, for somebody with a token. */
const OWN = ["/api/lifecycle/capabilities", "/api/lifecycle/browser-quota", "/api/lifecycle/governance"];

/** Pages, for a token or a share cookie. `/s/` takes an invite in the place of one. */
const PAGES = [
  "/",
  "/app",
  "/app/connect",
  "/app/inspect/s",
  "/app/operator/s",
  "/app/replay/s",
  "/app/session/s",
  "/s/s",
];

describe("the Worker's routes", () => {
  it("are the ones listed", () => {
    expect(PUBLIC_ROUTES.map(({ pattern }) => pattern.source)).toEqual(PUBLIC.map(([source]) => source));
    expect(API_ROUTES.map(({ method, template }) => `${method} ${template}`).sort()).toEqual(API);
    expect(DO_ROUTE_PATTERNS.map(({ source }) => source)).toEqual(PROXIED.map(([source]) => source));
  });

  it.each(PUBLIC)("serve %s to anyone", (_source, path) => {
    expect(publicRoute(path as string)).toBeDefined();
  });

  it.each(API)("ask who is calling: %s", (route) => {
    const [method, template] = route.split(" ") as [string, string];
    const path = template.replace(/\{\w+\}/g, "s");
    expect(publicRoute(path)).toBeUndefined();
    expect(dispatchApiRoute(method, path, API_ROUTE_REGISTRY).outcome).toBe("matched");
  });

  it.each(PROXIED)("ask who is calling: %s", (_source, path) => {
    expect(publicRoute(path as string)).toBeUndefined();
    expect(extractWorkerId(path as string)).toBe("s");
  });

  it.each(PAGES)("ask who is calling: %s", async (path) => {
    expect(publicRoute(path)).toBeUndefined();
    expect(resolveSpaRoute(path)).toBeDefined();
    // Of a link nobody is told whether it is one.
    expect((await handleRequest(request(path), ENV)).status).toBe(path === "/s/s" ? 404 : 401);
  });

  it.each(OWN)("ask who is calling: %s", async (path) => {
    const response = await handleRequest(request(path), ENV);
    expect(response.status).toBe(401);
  });

  it("know nobody by a request without credentials", async () => {
    const context = { workerId: "s", jwt: defaultConfig().jwt, shareTokenHash: "0", controlTokenHash: "0" };
    const nobody = { headers: new Headers() };
    const decode = () => Promise.reject(new Error("there is no token to read"));
    expect(shareRoleForRequest(nobody, context, 0)).toBeUndefined();
    expect(await browserSubjectForRequest(nobody, context, decode)).toBeUndefined();
  });
});
