//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a part of the server is made of, so that each can be a file of its own.
 *
 * A feature names its routes, its sockets and what it does in the background.
 * Adding one is a module and a line in `features.ts`: the application builds its
 * route table from there, answers nothing that is not in it, and asks who is
 * calling before any handler below runs. A handler can therefore take
 * `call.principal` as somebody the server knows.
 */

import { API_ROUTES, type HttpMethod, type RouteDef } from "../api-routes/index.ts";
import type { ControlPlane } from "../controlplane/index.ts";
import type { OutboundWay } from "../egress/index.ts";
import type { ApiKeyStore, ServerPrincipal } from "../serverauth/index.ts";
import type { ServerAppOptions } from "./app.ts";
import type { AuditLog } from "./audit-log.ts";
import type { EventStreams } from "./event-streams.ts";
import type { GatewayLogin } from "./gateway-login.ts";
import type { IdentityProvider } from "./identity.ts";
import { decodedPath, routeGuard, SESSION_IN_PATH } from "./route-binding.ts";
import type { ShareViewerRevocations } from "./viewer-revocation.ts";
import type { Door, Visit } from "./withdrawal.ts";
import type { SocketHandler } from "./ws/connection.ts";

/** What every handler may use. One per application. */
export interface AppServices extends ServerAppOptions {
  controlPlane: ControlPlane;
  /** Where it is written down who did what. */
  audit: AuditLog;
  /** The share viewers whose access was taken back. */
  revocations: ShareViewerRevocations;
  /** The event streams that are open. */
  streams: EventStreams;
  /**
   * When the tunnel share of a session ends, in wall-clock seconds, asked of
   * each part of the server that hands them out. No share is undefined, and one
   * whose end nobody knows is NaN.
   */
  readonly shareEnds: ((sessionId: string) => number | undefined)[];
  /** Tells callers apart. */
  readonly identity: IdentityProvider;
  /** The API keys that were handed out. */
  readonly apiKeys: ApiKeyStore;
  /** Wall-clock seconds, by the application's own clock. */
  clock(): number;
  /** The configuration, as the schema reads it. */
  config: Readonly<Record<string, unknown>>;
}

/** The section `name` of the configuration, in which every setting has a value. */
export function settingsOf<T = Readonly<Record<string, unknown>>>({ config }: AppServices, name: string): T {
  return config[name] as T;
}

/** How a service the operator configured is reached: through the egress proxy, if there is one. */
export function outboundWay({ config, outbound }: Pick<AppServices, "config" | "outbound">): OutboundWay {
  const { egress_proxy_url: proxy } = config.security as { egress_proxy_url: string | null };
  return { egressProxyUrl: proxy ?? undefined, ...outbound };
}

/** Something each application has one of, made when it is first asked for. */
export function perApp<T>(make: (app: AppServices) => T): (app: AppServices) => T {
  const made = new WeakMap<AppServices, { thing: T }>();
  return (app) => {
    const known = made.get(app) ?? { thing: make(app) };
    made.set(app, known);
    return known.thing;
  };
}

/** One request, once it is known who sent it. */
export interface RouteCall {
  request: Request;
  url: URL;
  /** The parts of the path in braces, decoded. */
  params: Readonly<Record<string, string>>;
  principal: ServerPrincipal;
  /** The connection's own remote address, when the runtime can tell. */
  clientAddress: string | undefined;
  /** The share link the caller came by, when that is what lets them in. */
  share?: { role: string; token: string } | undefined;
  /** The login of a request that came with a gateway's pass; null for a key that opens nothing. */
  gateway?: GatewayLogin | null | undefined;
  /** What this is to the guard over all that stays open. There for a route or a socket with a `door`. */
  visit?: Visit | undefined;
}

/** A route, and what answers it. */
export interface FeatureRoute {
  method: HttpMethod;
  /** A last part of `{*name}` stands for all that follows, as it was sent. */
  template: string;
  /** Whether it is answered without asking who is calling. */
  public?: true;
  /** What is open while it is answered, for one that takes its time over it. */
  door?: Door;
  handle(app: AppServices, call: RouteCall): Promise<Response>;
}

/** A path that is upgraded to a WebSocket. */
export interface FeatureSocket {
  template: string;
  /** What is open as long as it is, for one that ends with the right to it. */
  door?: Door;
  /** The conversation to have, or the answer when there is to be none: a socket that opens is for whoever asked. */
  open(app: AppServices, call: RouteCall): SocketHandler | Response | Promise<SocketHandler | Response>;
}

/**
 * A route of the contract the backends share, by the name it has there.
 *
 * Its path and method are the contract's, and so is what an id in it may be.
 */
export function sharedRoute(capability: string, handle: FeatureRoute["handle"], door?: Door): FeatureRoute {
  const route = API_ROUTES.find((one) => one.capability === capability) as RouteDef;
  return {
    method: route.method,
    template: route.template,
    ...(door && { door }),
    handle: async (app, call) => (await routeGuard(route, decodedPath(call.url.pathname))) ?? handle(app, call),
  };
}

/**
 * Something done for as long as the server runs.
 *
 * Called before anything is served. What is returned ends it, and resolves when
 * it has.
 */
export type BackgroundService = (app: AppServices) => Stop | Promise<Stop>;

/** Ends something, and resolves when it has ended. */
export type Stop = () => Promise<void>;

/** One part of the server. */
export interface ServerFeature {
  routes?: readonly FeatureRoute[];
  /** The routes whose paths the configuration decides. */
  mounted?(app: AppServices): readonly FeatureRoute[];
  sockets?: readonly FeatureSocket[];
  services?: readonly BackgroundService[];
  /** Ties it to the hub and the sessions of an application that has just been built. */
  install?(app: AppServices): void;
}

/** What a caller is told whom nobody knows. */
export const UNAUTHENTICATED = "authentication required";

/** One refusal, in the shape the reference's framework emits. */
export function refusal(status: number, detail: string, headers: Record<string, string> = {}): Response {
  return Response.json({ detail }, { status, headers });
}

/** The refusal for somebody that nothing they brought lets in here. */
export function unauthenticated(): Response {
  return refusal(401, UNAUTHENTICATED, { "WWW-Authenticate": "Bearer" });
}

/** The refusal for a path parameter that is no id, or nothing. */
export function malformedId(...ids: (string | undefined)[]): Response | undefined {
  return ids.every((id) => id !== undefined && SESSION_IN_PATH.test(id))
    ? undefined
    : refusal(422, "invalid route path parameters");
}
