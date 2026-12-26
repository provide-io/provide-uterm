//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The manager as a server: who may ask, and what answers.
 *
 * Port of `provide.uterm.manager.app` and `provide.uterm.manager.foreign_pages`.
 * It starts and ends processes. A web page of another site needs no answer to do
 * harm with a request, and a browser sends one to this machine for any page there
 * is: such a request is refused, and not only left unread.
 */

import { type RunningServer, type ServedApp, serveApp } from "../server/node-http.ts";
import { decodedPath, matchesShape } from "../server/route-binding.ts";
import { type SocketHandler, WS_IDLE_TIMEOUT_S } from "../server/ws/connection.ts";
import { OriginGate } from "../server/ws/origin-gate.ts";
import { AGENT_ROUTES } from "./agent-routes.ts";
import {
  ALLOW_UNAUTHENTICATED_ENV,
  assertMayServe,
  authorizeScope,
  isLoopbackBind,
  isOptedOut,
  type TokenAuthConfig,
  UNAUTHORIZED_BODY,
  UNAUTHORIZED_STATUS,
  WEBSOCKET_CLOSE_CODE,
} from "./auth.ts";
import { type ManagerConfig, managerConfig } from "./config.ts";
import { FLEET_ROUTES } from "./fleet-routes.ts";
import { failure, type ManagerRoute } from "./http.ts";
import type { LauncherTiming } from "./launcher.ts";
import { AgentManager } from "./manager.ts";
import type { ManagerOptions } from "./plugins.ts";

/** The variable that names the sites whose pages may use the manager, between commas. */
export const CORS_ORIGINS_ENV = "UTERM_CORS_ORIGINS";

const ROUTES: readonly ManagerRoute[] = [...FLEET_ROUTES, ...AGENT_ROUTES];

/** The methods a page of another site may use, if it may use any. */
const METHODS = "GET, POST, PUT, DELETE, OPTIONS";

/** How long a browser may remember that, in seconds. */
const PREFLIGHT_MAX_AGE_S = "600";

/** The sites whose pages may use this manager, which is never every site: their requests come with credentials. */
function allowedOrigins({ config, fleet }: AgentManager): readonly string[] {
  const named = fleet.variable(CORS_ORIGINS_ENV);
  const origins = named === "" ? config.cors_origins : named.split(",").map((one) => one.trim());
  const given = origins.filter((origin) => origin !== "");
  if (given.length === 0) {
    throw new Error(
      "CORS origin allowlist is empty; credentialed CORS requires an explicit list of origins " +
        `(set ${CORS_ORIGINS_ENV} or cors_origins)`,
    );
  }
  if (given.includes("*")) {
    throw new Error(
      "CORS wildcard origin '*' is not allowed when credentials are enabled; list explicit origins instead",
    );
  }
  return given;
}

/** What tells `manager` who may do what. Nothing when nobody needs a token. */
function tokensOf({ config, fleet }: AgentManager): TokenAuthConfig | undefined {
  const token = fleet.variable(config.auth_token_env_var);
  const optOut = fleet.variable(ALLOW_UNAUTHENTICATED_ENV);
  assertMayServe(config.host, token, optOut, config.auth_token_env_var);
  if (token === "") {
    fleet.logger.warn({ hint: `Set ${config.auth_token_env_var} to enable` }, "api_token_auth_disabled");
    return undefined;
  }
  // The secret the workers' own tokens are made of is itself one, unless that is turned off.
  const workerToken = fleet.variable(config.auth_worker_token_env_var) || undefined;
  return {
    token,
    workerToken,
    workerSecret: workerToken,
    enforcePerAgentWorkerToken: config.enforce_per_agent_worker_token,
    publicPaths: new Set(config.auth_public_paths),
    publicPrefixes: config.auth_public_prefixes,
  };
}

/** Listen to nothing in particular until the peer is gone. */
async function hold(connection: Parameters<SocketHandler>[0], gone: AbortSignal): Promise<void> {
  while (!gone.aborted) {
    await connection.receive(WS_IDLE_TIMEOUT_S);
  }
}

/** A manager, and the API in front of it. */
export class ManagerApp implements ServedApp {
  readonly manager: AgentManager;
  readonly #tokens: TokenAuthConfig | undefined;
  /** Whether a request has to be for a name of this machine. */
  readonly #onlyHere: boolean;
  readonly #origins: OriginGate;
  readonly #sockets: Readonly<Record<string, SocketHandler>>;

  /** @throws {Error} When the configuration cannot be, or would let anybody in. */
  constructor(config: ManagerConfig, options: ManagerOptions, timing?: Partial<LauncherTiming>) {
    const manager = new AgentManager(config, options, timing);
    const { fleet } = manager;
    this.manager = manager;
    this.#tokens = tokensOf(manager);
    this.#onlyHere = this.#tokens === undefined && !isOptedOut(fleet.variable(ALLOW_UNAUTHENTICATED_ENV));
    this.#origins = new OriginGate(allowedOrigins(manager));
    this.#sockets = {
      "/ws/swarm": async (connection, gone) => {
        const enough = fleet.listen((status) => connection.sendText(status));
        await hold(connection, gone).finally(enough);
      },
      "/ws/mcp-client": async (connection, gone) => {
        const goodbye = manager.welcome();
        await hold(connection, gone).finally(goodbye);
      },
    };
    fleet.restore();
  }

  async start(): Promise<() => Promise<void>> {
    return this.manager.start();
  }

  async handle(request: Request): Promise<Response> {
    const refused = this.#stranger(request);
    if (refused !== undefined) {
      return refused;
    }
    const origin = request.headers.get("origin");
    const response =
      origin !== null && request.headers.has("access-control-request-method")
        ? new Response("OK", { headers: preflightHeaders(request) })
        : await this.#answer(request);
    if (origin !== null) {
      response.headers.set("Access-Control-Allow-Origin", origin);
      response.headers.set("Access-Control-Allow-Credentials", "true");
      response.headers.append("Vary", "Origin");
    }
    return response;
  }

  async upgrade(request: Request): Promise<Response | SocketHandler> {
    const refused = this.#stranger(request);
    if (refused !== undefined) {
      return refused;
    }
    const path = pathOf(request);
    const scope = { type: "websocket", path, queryString: new URL(request.url).search };
    if (this.#tokens !== undefined && !authorizeScope(this.#tokens, scope).allow) {
      return async (connection) => connection.close(WEBSOCKET_CLOSE_CODE);
    }
    return Object.hasOwn(this.#sockets, path) ? (this.#sockets[path] as SocketHandler) : notFound();
  }

  /** The refusal of what a web page asks that has no business here. */
  #stranger({ headers, url }: Request): Response | undefined {
    if (!this.#origins.admits(headers, false)) {
      return failure(403, "origin not allowed");
    }
    // Without a token, being on this machine is all that lets somebody in. A
    // site whose name is pointed at this machine has its pages ask from it.
    const host = headers.get("host") ?? new URL(url).host;
    return this.#onlyHere && !isLoopbackBind(host.replace(/:\d*$/, "").replace(/^\[(.*)\]$/, "$1"))
      ? failure(403, "host not allowed")
      : undefined;
  }

  async #answer(request: Request): Promise<Response> {
    const { method, headers } = request;
    const scope = { type: "http", method, path: pathOf(request), headers: [...headers] };
    return this.#tokens === undefined || authorizeScope(this.#tokens, scope).allow
      ? answerRequest(this.manager, request)
      : new Response(UNAUTHORIZED_BODY, {
          status: UNAUTHORIZED_STATUS,
          headers: { "content-type": "application/json" },
        });
  }
}

/** What a request asks for. Who may ask is read off the same path. */
function pathOf({ url }: Request): string {
  return decodedPath(new URL(url).pathname);
}

/** Answer a request of somebody who may ask it. */
export async function answerRequest(manager: AgentManager, request: Request): Promise<Response> {
  const path = pathOf(request);
  const here = ROUTES.filter(({ template }) => matchesShape(path, template));
  const route = here.find(({ method }) => method === request.method);
  if (route === undefined) {
    const allow = here.map(({ method }) => method).sort();
    return allow.length === 0
      ? notFound()
      : Response.json({ detail: "Method Not Allowed" }, { status: 405, headers: { Allow: allow.join(", ") } });
  }
  // Of no meaning to a route that is not of an agent.
  const agentId = path.split("/")[2] as string;
  return route.handle(manager, { request, query: new URL(request.url).searchParams, agentId });
}

function notFound(): Response {
  return Response.json({ detail: "Not Found" }, { status: 404 });
}

/** What a browser is told that asks whether a page may send a request. */
function preflightHeaders({ headers }: Request): Record<string, string> {
  const asked = headers.get("access-control-request-headers");
  return {
    "Access-Control-Allow-Methods": METHODS,
    "Access-Control-Max-Age": PREFLIGHT_MAX_AGE_S,
    ...(asked !== null && { "Access-Control-Allow-Headers": asked }),
  };
}

/**
 * A manager by `config`, with the fleet it had when it last stopped.
 *
 * @throws {Error} When the configuration cannot be, or would let anybody in.
 */
export function createManagerApp(
  config: Partial<ManagerConfig> = {},
  options: ManagerOptions = {},
  timing?: Partial<LauncherTiming>,
): ManagerApp {
  return new ManagerApp(managerConfig(config), options, timing);
}

/** Serve `app` where its configuration says, which is where it was found that it may be. */
export function serveManager(app: ManagerApp): Promise<RunningServer> {
  const { host, port } = app.manager.config;
  return serveApp(app, { host, port });
}
