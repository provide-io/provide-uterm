//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The HTTP application: a request goes in, a response comes out.
 *
 * Port of what `provide.uterm.server.app.routes_wiring` assembles: the probes,
 * and the `require_authenticated` dependency that sits in front of everything
 * else. What there is besides is in `features.ts`.
 *
 * Framework-neutral on purpose. Node's `http` and a Worker's `fetch` both hand
 * over a method, a URL and some headers, and this needs nothing else; the
 * Node binding lives in `node-http.ts` and is the only part that imports a
 * runtime.
 *
 * Three orderings here are contract rather than implementation:
 *
 * * **Route first, then authenticate.** A path in no route table is a 404
 *   whether or not the caller has a token, which is what the reference's
 *   framework does — matching happens before a dependency runs.
 * * **Authenticate before existence.** A caller with no credential asking for
 *   a session that does not exist gets 401 and not 404. The other way round,
 *   anyone could enumerate session ids by reading the status code.
 * * **One refusal for two failures.** No credential and a credential that
 *   does not verify produce the same status and the same bytes. A different
 *   message for either is an oracle for whether a guess was well-formed.
 */

import type { CaptureStateStore } from "../capturestate/index.ts";
import { type ControlPlane, MemoryControlPlane } from "../controlplane/index.ts";
import type { OutboundWay } from "../egress/index.ts";
import { ANONYMOUS_SUBJECT, ApiKeyStore, anonymousPrincipal, extractBearerToken } from "../serverauth/index.ts";
import {
  coerceServerConfig,
  SERVER_CONFIG_DEFAULTS,
  type SecurityPosture,
  UI_DEFAULTS,
} from "../serverconfig/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger, type Logger } from "../telemetry/index.ts";
import { requestScope } from "../telemetry/request.ts";
import { type AuditChainSettings, AuditLog } from "./audit-log.ts";
import { EventStreams } from "./event-streams.ts";
import {
  type AppServices,
  type FeatureRoute,
  refusal,
  type Stop,
  UNAUTHENTICATED,
  unauthenticated,
} from "./feature.ts";
import { FEATURES } from "./features.ts";
import type { GatewayLogins } from "./gateway-login.ts";
import { gatewayLoginsOf } from "./gateways.ts";
import { healthReport, livenessReport, readinessReport, serverFeatures } from "./health.ts";
import {
  DEFAULT_TOKEN_COOKIE,
  exchangeLoginTicketResponse,
  isAppTicketExchangePath,
  isLoopbackRequest,
  LoginTicketStore,
  mountPrefix,
} from "./login-tickets.ts";
import { guardedAnswer, guardedSocket, visitAt } from "./open-doors.ts";
import { OutputPolicyUnavailableError } from "./output-policy.ts";
import type { RecordingAccess } from "./recording-routes.ts";
import { identityProviderFor, type RequestAuthSettings, requestCaller, upgradeCaller } from "./request-auth.ts";
import { loggedRequest } from "./request-log.ts";
import { matchesShape } from "./route-binding.ts";
import { featureRoutes, isAt, pathParams, type ServerRoute, SOCKET_ROUTES } from "./server-routes.ts";
import type { SessionHub } from "./session-hub.ts";
import type { SessionLifecycle } from "./session-lifecycle.ts";
import type { SessionRegistry } from "./session-registry.ts";
import type { SocketHandler } from "./ws/connection.ts";
import { OriginGate } from "./ws/origin-gate.ts";

/** What a server app is built with. */
export interface ServerAppOptions {
  loginTickets?: LoginTicketStore | undefined;
  appPath?: string | undefined;
  tokenCookie?: string | undefined;
  registry: SessionRegistry;
  auth: RequestAuthSettings;
  /** The hub the lease routes arbitrate through. */
  hub: SessionHub;
  /** What makes, changes, runs and removes sessions. */
  sessions: SessionLifecycle;
  /** The captured sessions that outlive a restart and those that ended, if they are kept. */
  captureState?: CaptureStateStore | undefined;
  /** Where recordings are read back from: bootstrap supplies the runtimes. */
  recordings: RecordingAccess;
  /** The version health reports. */
  version: string;
  /** Where state is kept, across a restart if it is on disk. In memory unless given. Closed by the application. */
  controlPlane?: ControlPlane | undefined;
  /** When the process started, in seconds. */
  startupTime: number;
  /** How services the operator configured are reached. The platform's own way unless a test says otherwise. */
  outbound?: OutboundWay | undefined;
  /** The clock, in seconds. The runtime's own unless a test says otherwise. */
  now?: (() => number) | undefined;
  /** Where audit records go. The runtime's own logger unless one is supplied. */
  logger?: Logger | undefined;
  /** The audit chain to write them to as well, if one is kept. */
  auditChain?: AuditChainSettings | undefined;
  /** The pages besides this server's own that may open a WebSocket: `server.allowed_origins`. */
  allowedOrigins?: readonly string[] | undefined;
  /** Let anybody the server knows watch a worker that has no session: `auth.allow_adhoc_browser_observers`. */
  allowAdhocBrowserObservers?: boolean | undefined;
  /** Every WebSocket is an admin's. For end-to-end tests of a browser; never for a server others can reach. */
  testMode?: boolean | undefined;
  /** The whole configuration, as the schema reads it. The defaults unless given. */
  config?: Readonly<Record<string, unknown>> | undefined;
  /** Every counter there is, live. */
  metrics?: ReadonlyMap<string, number> | undefined;
  /** What the server says about its own settings. Read off `config` unless given. */
  posture?: SecurityPosture | undefined;
  /** Let session webhooks go to this machine: the effective permission, which only bootstrap works out. */
  allowLoopbackDestinations?: boolean | undefined;
  /** Where the built frontend is. Without it the pages are there and its files are not. */
  frontendDir?: string | undefined;
  /** What every response carries besides its own headers. */
  securityHeaders?: ReadonlyArray<readonly [string, string]> | undefined;
}

/** A built application. */
export interface ServerApp {
  readonly loginTickets?: LoginTicketStore | undefined;
  /**
   * Answer one request.
   *
   * `clientAddress` is the connection's own remote address, which the lease
   * routes charge their rate limit against. It is a second argument and not a
   * header because a header is a thing the client writes: the reference reads
   * the socket for exactly this reason, and a runtime that cannot say where a
   * request came from passes nothing and shares one bucket with the others.
   */
  handle(request: Request, clientAddress?: string): Promise<Response>;
  /**
   * What to do with a request to upgrade to a WebSocket: the conversation to
   * have once it is accepted, or the answer that refuses it.
   */
  upgrade(request: Request, clientAddress?: string): Promise<Response | SocketHandler>;
  /**
   * Begin what is done in the background, before anything serves the application.
   *
   * @returns What ends it: from then on the application is not ready, and the
   *   promise resolves when nothing is left running.
   * @throws {Error} When a part of it cannot begin. Nothing is left running then.
   */
  start(): Promise<Stop>;
  /**
   * Whether startup finished.
   *
   * Settable because it is: the probes answer differently before and after, and a
   * server that reported ready from the first instant would take traffic it
   * could not yet serve.
   */
  ready: boolean;
  /** Every route there is, and which of them anybody may ask. */
  readonly routes: readonly ServerRoute[];
}

/** The parts of the app an operational handler reads. */
interface BuiltApp {
  options: ServerAppOptions;
  controlPlane: ControlPlane;
  ready: boolean;
}

/** What a probe answers. */
type Probe = (app: BuiltApp) => { status: number; body: unknown };

/** The probes, which carry no authentication, by path. */
const PROBES = new Map<string, Probe>([
  [
    "/api/health",
    (app) =>
      healthReport({
        registryAttached: true,
        ready: app.ready,
        startupTime: app.options.startupTime,
        features: serverFeatures(app.options.config ?? SERVER_CONFIG_DEFAULTS),
        version: app.options.version,
        activeSessions: app.options.registry.size,
        controlPlaneBackend: app.controlPlane.backend,
        now: (app.options.now ?? (() => Date.now() / 1000))(),
      }),
  ],
  ["/healthz", () => livenessReport()],
  ["/readyz", (app) => readinessReport(app.ready)],
]);

const FEATURE_SOCKETS = FEATURES.flatMap(({ sockets = [] }) => sockets);

/** Build the application. */
export function createServerApp(options: ServerAppOptions): ServerApp {
  const controlPlane = options.controlPlane ?? new MemoryControlPlane();
  const app: BuiltApp = { options, controlPlane, ready: true };
  const { revocations } = options.hub.authorization;
  const clock = options.now ?? (() => Date.now() / 1000);
  const loginTickets = options.loginTickets ?? new LoginTicketStore({ clock });
  const appPath = options.appPath ?? UI_DEFAULTS.appPath;
  const tokenCookie = options.tokenCookie ?? DEFAULT_TOKEN_COOKIE;
  const parts: Omit<AppServices, "identity"> = {
    ...options,
    controlPlane,
    audit: new AuditLog(options.logger, options.now),
    revocations,
    streams: new EventStreams(options.hub.maxConnectionsPerPrincipal),
    apiKeys: new ApiKeyStore({ now: clock }),
    clock,
    shareEnds: [],
    config: options.config ?? coerceServerConfig(SERVER_CONFIG_DEFAULTS),
  };
  const services: AppServices = { ...parts, identity: identityProviderFor(parts) };
  for (const feature of FEATURES) {
    feature.install?.(services);
  }
  const probes = [...PROBES].map(
    ([template, probe]): FeatureRoute => ({
      method: "GET",
      template,
      public: true,
      handle: async () => {
        const { status, body } = probe(app);
        return Response.json(body, { status });
      },
    }),
  );
  function exchange(request: Request, url: URL, clientAddress?: string): Response {
    return exchangeLoginTicketResponse(request, url.searchParams.get("ticket") ?? "", {
      store: loginTickets,
      clientAddress,
      appPath,
      tokenCookie,
    });
  }
  // The exchange is authorized by the ticket itself. Minting requires the
  // bearer alone, independent of any existing cookie on the request.
  const tickets: FeatureRoute[] = [
    {
      method: "GET",
      template: "/auth/ticket",
      public: true,
      handle: async (_, { request, url, clientAddress }) => exchange(request, url, clientAddress),
    },
    {
      method: "POST",
      template: "/auth/ticket",
      public: true,
      async handle(app, { request, clientAddress }) {
        if (!isLoopbackRequest(request, clientAddress)) return refusal(403, "forbidden");
        const token = extractBearerToken(request.headers);
        if (token === undefined) return unauthenticated();
        const principal = await app.identity.principal({
          headers: new Headers({ authorization: `Bearer ${token}` }),
          clientAddress,
        });
        if (principal.subject_id === ANONYMOUS_SUBJECT) return unauthenticated();
        const ticket = loginTickets.issue(token);
        const prefix = mountPrefix(appPath);
        return Response.json(
          { ticket, url: `${prefix}/?ticket=${ticket}`, expires_in: Math.trunc(loginTickets.ttlSeconds) },
          { headers: { "Cache-Control": "no-store" } },
        );
      },
    },
  ];
  const routes = [...probes, ...tickets, ...featureRoutes(services)];
  const origins = new OriginGate(options.allowedOrigins ?? []);
  const logger = options.logger ?? getLogger("provide.uterm.server.viewers");
  const requestLogger = options.logger ?? getLogger("provide.uterm.server.http");

  async function handle(request: Request, clientAddress?: string): Promise<Response> {
    const url = new URL(request.url);
    const here = routes.filter((one) => isAt(url.pathname, one.template));
    const route = here.find((one) => one.method === request.method.toUpperCase());
    const template = route?.template ?? "unmatched";
    return requestScope(request.headers, template, async () => {
      const respond = () => answer(request, url, here, route, clientAddress);
      return secured(await loggedRequest(request, respond, options.hub, requestLogger, template));
    });
  }

  /** Every answer carries these, whatever it is. */
  function secured(response: Response): Response {
    for (const [name, value] of options.securityHeaders ?? []) {
      response.headers.append(name, value);
    }
    return response;
  }

  async function answer(
    request: Request,
    url: URL,
    here: FeatureRoute[],
    route: FeatureRoute | undefined,
    clientAddress?: string,
  ): Promise<Response> {
    const path = url.pathname;
    const method = request.method.toUpperCase();

    if (method === "GET" && isAppTicketExchangePath(path, appPath) && url.searchParams.has("ticket")) {
      return exchange(request, url, clientAddress);
    }

    // Nothing that is not in the table is answered, whatever the handlers
    // below would make of it, and nothing in it that is not public before
    // the caller is known: neither whether a session exists nor the grammar
    // of an id is for an anonymous caller to probe.
    if (here.length === 0) {
      return refusal(404, "Not Found");
    }
    if (route === undefined) {
      const allowed = here.map((one) => one.method).sort();
      return refusal(405, "Method Not Allowed", { Allow: allowed.join(", ") });
    }
    const params = pathParams(path, route.template);
    if (route.public === true) {
      return route.handle(services, { request, url, params, principal: anonymousPrincipal(), clientAddress });
    }
    const known = await requestCaller(services, { headers: request.headers, clientAddress }, method, path);
    if (known instanceof Response) {
      return known;
    }
    // A pass for a key that opens nothing is still a pass.
    if (known.principal.subject_id === ANONYMOUS_SUBJECT && known.gateway === undefined) {
      options.hub.store.metric("auth_failures_http_total");
      return refusal(401, UNAUTHENTICATED);
    }
    const call = { request, url, params, ...known, clientAddress };
    try {
      if (route.door === undefined) {
        return await route.handle(services, call);
      }
      const visit = visitAt(route.door, call);
      return await guardedAnswer(services, visit, request, (guarded) =>
        route.handle(services, { ...call, request: guarded, visit }),
      );
    } catch (error) {
      if (!(error instanceof OutputPolicyUnavailableError)) {
        throw error;
      }
      // The request is in order, and it is no fault of this server's.
      requestLogger.warn({ worker_id: error.workerId, error: diagnosticCode(error) }, "output_policy_failed");
      return refusal(503, "output policy unavailable");
    }
  }

  /**
   * Who may open which conversation.
   *
   * The page that asks, then the caller, and only then what they ask for:
   * neither a route nor a session is for somebody the server does not know.
   */
  async function upgrade(request: Request, clientAddress?: string): Promise<Response | SocketHandler> {
    const opened = await open(request, clientAddress);
    return opened instanceof Response ? secured(opened) : opened;
  }

  async function open(request: Request, clientAddress?: string): Promise<Response | SocketHandler> {
    const url = new URL(request.url);
    if (!origins.admits(request.headers, url.protocol === "https:")) {
      logger.warn({}, "websocket_origin_rejected");
      return refusal(403, "origin not allowed");
    }
    const known = await upgradeCaller(services, { headers: request.headers, clientAddress }, url.pathname);
    if (known instanceof Response) {
      return known;
    }
    if (known.principal.subject_id === ANONYMOUS_SUBJECT) {
      options.hub.store.metric("auth_failures_ws_total");
      return unauthenticated();
    }
    const socket = FEATURE_SOCKETS.find((one) => matchesShape(url.pathname, one.template));
    if (socket === undefined) {
      return refusal(404, "Not Found");
    }
    const params = pathParams(url.pathname, socket.template);
    const call = { request, url, params, ...known, clientAddress };
    if (socket.door === undefined) {
      return socket.open(services, call);
    }
    const visit = visitAt(socket.door, call);
    const opened = await socket.open(services, { ...call, visit });
    if (opened instanceof Response) {
      return opened;
    }
    const guarded = guardedSocket(services, visit, opened);
    const { gateway } = known;
    return gateway
      ? (connection, gone) => {
          (gatewayLoginsOf(services) as GatewayLogins).opened(gateway, visit);
          return guarded(connection, gone);
        }
      : guarded;
  }

  async function start(): Promise<Stop> {
    const stops: Stop[] = [];
    const stop = async () => {
      app.ready = false;
      await Promise.all(stops.map((one) => one()));
      // The last thing: what ends may still have something to write down.
      await controlPlane.close();
    };
    try {
      await controlPlane.migrate();
      for (const begin of FEATURES.flatMap(({ services: all = [] }) => all)) {
        stops.push(await begin(services));
      }
    } catch (error) {
      await stop();
      throw error;
    }
    return stop;
  }

  return {
    loginTickets,
    routes: [...routes, ...SOCKET_ROUTES],
    handle,
    upgrade,
    start,
    get ready(): boolean {
      return app.ready;
    },
    set ready(value: boolean) {
      app.ready = value;
    },
  };
}
