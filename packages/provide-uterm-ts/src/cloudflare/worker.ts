//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What every request to the deployment goes through.
 *
 * Port of `provide.uterm.cloudflare.entry`.
 *
 * A route is answered here or by the Durable Object of the session it is
 * about. An object is only asked for somebody who showed something that may
 * let them in: a request without any credential is turned away here, so that
 * nobody can have objects started by asking for them.
 */

import { API_ROUTE_REGISTRY, type RouteDef } from "../api-routes/index.ts";
import { dispatchApiRoute, rolesSatisfyRoute } from "./api-dispatch.ts";
import { type CloudflareConfig, configFromEnv } from "./config.ts";
import { FLEET_CAPABILITIES } from "./fleet.ts";
import { isCrossSite, isStateChanging, isUpgrade, jsonResponse, notFound, withSecurityHeaders } from "./http.ts";
import { extractBearerOrCookie } from "./jwt.ts";
import { requirePrincipal } from "./principal.ts";
import { deleteKvSession } from "./registry.ts";
import { readCookie, shareCookieName } from "./session-auth.ts";
import { INVITE_REDEEM_HEADER } from "./session-fetch.ts";
import { extractWorkerId, publicRoute } from "./worker-routes.ts";
import type { WorkerEnv } from "./workerd.ts";

/** What this deployment is called where it says how it is. */
const SERVICE_NAME = "provide-uterm-cloudflare";

/** The sockets that a worker's token opens, and no caller's. */
const WORKER_SOCKET = /^\/(?:ws\/worker|ws\/raw|tunnel)\//;

/** What a deployment here does not do, and says so. */
const UNSUPPORTED = {
  browser_quota: { error: "per_principal_browser_quota_unsupported", route: "/api/lifecycle/browser-quota" },
  governance: { error: "unsupported_governance", route: "/api/lifecycle/governance" },
} as const;

/** Answer a request, and never with what went wrong inside. */
export async function handleRequest(request: Request, env: WorkerEnv): Promise<Response> {
  let config: CloudflareConfig;
  try {
    config = configFromEnv(env);
  } catch (error) {
    // Says which setting is refused, and not what it is.
    console.error(`refusing to serve: ${(error as Error).message}`);
    return jsonResponse({ error: "misconfigured" }, 500);
  }
  let response: Response;
  try {
    response = await route(request, env, config);
  } catch (error) {
    console.error(`request failed: ${(error as Error).stack}`);
    response = jsonResponse({ error: "internal error" }, 500);
  }
  // The answer to an upgrade carries the socket, and no page.
  return response.status === 101 ? response : withSecurityHeaders(response, config);
}

async function route(request: Request, env: WorkerEnv, config: CloudflareConfig): Promise<Response> {
  const path = new URL(request.url).pathname;
  if (publicRoute(path)?.kind === "health") {
    return jsonResponse({ ok: true, service: SERVICE_NAME, environment: config.environment });
  }
  if (path.startsWith("/api/lifecycle/")) {
    const refusal = (await requirePrincipal(request, config.jwt)).refusal ?? lifecycle(path);
    if (refusal !== undefined) {
      return refusal;
    }
  }
  if (path.startsWith("/api/")) {
    return await apiRoute(request, env, config, path);
  }
  const workerId = extractWorkerId(path);
  if (workerId === undefined) {
    return notFound(path);
  }
  return (await turnAway(request, config, path, workerId)) ?? (await askSession(request, env, workerId));
}

/** What the deployment can do about browsers' lifecycles, which is nothing. */
function lifecycle(path: string): Response | undefined {
  if (path === "/api/lifecycle/capabilities") {
    return jsonResponse(
      Object.fromEntries(
        Object.entries(UNSUPPORTED).map(([name, { error, route: refusalRoute }]) => [
          name,
          { supported: false, error, refusal_route: refusalRoute },
        ]),
      ),
    );
  }
  const found = Object.values(UNSUPPORTED).find(({ route: refusalRoute }) => refusalRoute === path);
  return found && jsonResponse({ error: found.error, supported: false }, 501);
}

/** Answer a route of the shared contract. */
async function apiRoute(request: Request, env: WorkerEnv, config: CloudflareConfig, path: string): Promise<Response> {
  const found = dispatchApiRoute(request.method, path, API_ROUTE_REGISTRY);
  switch (found.outcome) {
    case "method_not_allowed":
      return jsonResponse({ error: "method not allowed" }, found.status, { Allow: found.allow.join(", ") });
    case "invalid_route_parameter":
      return jsonResponse({ error: "invalid route parameter" }, found.status);
    case "matched":
      break;
    default:
      return notFound(path);
  }

  const { principal, refusal } = await requirePrincipal(request, config.jwt);
  if (refusal !== undefined) {
    return refusal;
  }
  const { capability, params, scope } = found;
  if (!rolesSatisfyRoute(found as Pick<RouteDef, "roles">, principal.roles)) {
    return jsonResponse({ error: "forbidden" }, 403);
  }
  if (isStateChanging(request.method) && isCrossSite(request)) {
    return jsonResponse({ error: "cross_site_blocked" }, 403);
  }
  if (scope === "global") {
    const handler = FLEET_CAPABILITIES[capability];
    return handler === undefined ? notFound(path) : await handler({ request, env, config, principal, params });
  }
  const sessionId = params.session_id as string;
  const response = await askSession(request, env, sessionId);
  if (capability === "sessions.delete" && response.ok) {
    await deleteKvSession(env, sessionId);
  }
  return response;
}

/**
 * The answer for somebody whom no session would let in, or nothing.
 *
 * The session's object has the last word. It knows the tokens of its tunnel
 * and of its shares, so of those it is only asked here whether there is one.
 */
async function turnAway(
  request: Request,
  config: CloudflareConfig,
  path: string,
  workerId: string,
): Promise<Response | undefined> {
  if (isUpgrade(request.headers) && WORKER_SOCKET.test(path)) {
    return extractBearerOrCookie(request) === undefined
      ? jsonResponse({ error: "worker authentication required" }, 403)
      : undefined;
  }
  const cookies = request.headers.get("Cookie") ?? "";
  if (readCookie(cookies, shareCookieName(workerId)) !== undefined) {
    return undefined;
  }
  return (await requirePrincipal(request, config.jwt)).refusal;
}

/** Have a session's own object answer. */
async function askSession(request: Request, env: WorkerEnv, sessionId: string): Promise<Response> {
  const namespace = env.SESSION_RUNTIME;
  if (namespace === undefined) {
    return jsonResponse({ error: "SESSION_RUNTIME binding missing" }, 500);
  }
  return await namespace.get(namespace.idFromName(sessionId)).fetch(fromOutside(request));
}

/** A request without the header by which the Worker makes itself known. */
function fromOutside(request: Request): Request {
  if (!request.headers.has(INVITE_REDEEM_HEADER)) {
    return request;
  }
  const headers = new Headers(request.headers);
  headers.delete(INVITE_REDEEM_HEADER);
  return new Request(request, { headers });
}
