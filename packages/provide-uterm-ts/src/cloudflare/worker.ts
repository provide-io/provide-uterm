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
 * let them in, and was found good: anybody else is turned away here, so that
 * nobody can have objects started by asking for them.
 */

import { getLogger } from "@provide-io/telemetry";
import { API_ROUTE_REGISTRY, type RouteDef } from "../api-routes/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { dispatchApiRoute, rolesSatisfyRoute } from "./api-dispatch.ts";
import { serveAsset } from "./assets.ts";
import { type CloudflareConfig, configFromEnv } from "./config.ts";
import { FLEET_CAPABILITIES } from "./fleet.ts";
import type { GlobalHandler } from "./global-access.ts";
import { guestOf } from "./guest.ts";
import { isCrossSite, isStateChanging, isUpgrade, jsonResponse, notFound, withSecurityHeaders } from "./http.ts";
import { extractBearerOrCookie } from "./jwt.ts";
import { servePage } from "./pages.ts";
import { requirePrincipal } from "./principal.ts";
import { workerOf } from "./session-auth.ts";
import { SessionEntry } from "./session-entry.ts";
import { namesASession, pathOf } from "./session-id.ts";
import { askSession, deleteSession } from "./session-stub.ts";
import { extractWorkerId, publicRoute, resolveSpaRoute } from "./worker-routes.ts";
import { type WorkerEnv, wallNow } from "./workerd.ts";

/** What this deployment is called where it says how it is. */
const SERVICE_NAME = "provide-uterm-cloudflare";

/** The sockets that a worker's token opens, and no caller's. */
const WORKER_SOCKET = /^\/(?:ws\/worker|ws\/raw|tunnel)\//;

/** What the guest of a session may ask of the shared contract without signing in, which is what its page does. */
const GUEST_CAPABILITIES: ReadonlySet<string> = new Set(["sessions.get", "sessions.snapshot"]);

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
    getLogger("provide.uterm.cloudflare").error({ error: diagnosticCode(error) }, "worker_misconfigured");
    return jsonResponse({ error: "misconfigured" }, 500);
  }
  let response: Response;
  try {
    response = await route(request, env, config);
  } catch (error) {
    getLogger("provide.uterm.cloudflare").error({ error: diagnosticCode(error) }, "worker_request_failed");
    response = jsonResponse({ error: "internal error" }, 500);
  }
  // The answer to an upgrade carries the socket, and no page.
  return response.status === 101 ? response : withSecurityHeaders(response, config);
}

async function route(request: Request, env: WorkerEnv, config: CloudflareConfig): Promise<Response> {
  const path = pathOf(request);
  // Everything that changes something takes the cookie that somebody signed in with.
  if (isStateChanging(request.method) && isCrossSite(request)) {
    return jsonResponse({ error: "cross_site_blocked" }, 403);
  }
  const open = publicRoute(path);
  if (open !== undefined) {
    return open.name === undefined
      ? jsonResponse({ ok: true, service: SERVICE_NAME, environment: config.environment })
      : await serveAsset(request, env, open.name);
  }
  const page = resolveSpaRoute(path);
  if (page !== undefined) {
    return await servePage(request, env, config, page);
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
  return (await turnAway(request, env, config, path, workerId)) ?? (await askSession(request, env, workerId));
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

  const { capability, params, scope } = found;
  if (params.session_id !== undefined && !namesASession(params.session_id)) {
    return jsonResponse({ error: "invalid route parameter" }, 422);
  }
  if (GUEST_CAPABILITIES.has(capability) && (await guestOf(request, env, config, params.session_id as string))) {
    return await askSession(request, env, params.session_id as string);
  }
  const { principal, refusal } = await requirePrincipal(request, config.jwt);
  if (refusal !== undefined) {
    return refusal;
  }
  if (!rolesSatisfyRoute(found as Pick<RouteDef, "roles">, principal.roles)) {
    return jsonResponse({ error: "forbidden" }, 403);
  }
  if (scope === "global") {
    const handler = FLEET_CAPABILITIES[capability] as GlobalHandler;
    return await handler({ request, env, config, principal, params });
  }
  const sessionId = params.session_id as string;
  return capability === "sessions.delete"
    ? await deleteSession(request, env, sessionId, principal)
    : await askSession(request, env, sessionId);
}

/**
 * The answer for somebody whom no session would let in, or nothing.
 *
 * The session's object has the last word: it alone knows whom the session is
 * for, and the last digests of its tunnel's token while the registry fails.
 */
async function turnAway(
  request: Request,
  env: WorkerEnv,
  config: CloudflareConfig,
  path: string,
  workerId: string,
): Promise<Response | undefined> {
  if (isUpgrade(request.headers) && WORKER_SOCKET.test(path)) {
    const entry = new SessionEntry(env.SESSION_REGISTRY);
    const isWorker = (): boolean => workerOf(request, config, entry, wallNow()) !== undefined;
    if (extractBearerOrCookie(request) !== undefined && !isWorker()) {
      await entry.refresh(workerId);
    }
    return entry.unreadable || isWorker() ? undefined : jsonResponse({ error: "worker authentication required" }, 403);
  }
  return (await guestOf(request, env, config, workerId))
    ? undefined
    : (await requirePrincipal(request, config.jwt)).refusal;
}
