//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The gateways of a server: judging their passes, and the two doors that are no
 * socket.
 *
 * Port of the Python modules `provide.uterm.server.app.gateways` and
 * `provide.uterm.server.routes.gateway`. The doors open to a pass alone, and a
 * server without gateways does not have them.
 */

import type { ServerPrincipal } from "../serverauth/index.ts";
import type { GatewayConfig } from "../serverconfig/index.ts";
import { carriesPass } from "../sshlogin/index.ts";
import { getLogger } from "../telemetry/index.ts";
import { every } from "./background.ts";
import {
  type AppServices,
  type FeatureRoute,
  perApp,
  type RouteCall,
  refusal,
  type ServerFeature,
  settingsOf,
} from "./feature.ts";
import {
  doorOf,
  type GatewayLogin,
  GatewayLogins,
  gatewayPrincipal,
  KEY_ENDED_CLOSE_CODE,
  KnockRefusedError,
} from "./gateway-login.ts";
import type { Caller } from "./identity.ts";
import { decodedPath } from "./route-binding.ts";
import { mayRead } from "./session-access.ts";
import { SshKeys } from "./ssh-keys.ts";
import type { SocketHandler } from "./ws/connection.ts";

/** How often the keys of the open sockets are looked up again, in seconds. */
export const RECHECK_EVERY_S = 0.5;

/** `[auth]`, as much as this reads. */
interface GatewaySettings {
  gateways: readonly GatewayConfig[];
  ssh_key_max_idle_days: number;
  clock_skew_seconds: number;
}

/** What lets people in through the configured gateways; nothing if there are none. */
export const gatewayLoginsOf = perApp((app): GatewayLogins | undefined => {
  const auth = settingsOf<GatewaySettings>(app, "auth");
  if (auth.gateways.length === 0) {
    return undefined;
  }
  const { audit, controlPlane, hub } = app;
  // The clock of the sessions: a pass that was made before the start is refused.
  const now = () => app.clock();
  return new GatewayLogins({
    gateways: auth.gateways,
    publicBaseUrl: settingsOf<{ public_base_url: string }>(app, "server").public_base_url,
    clockSkewS: auth.clock_skew_seconds,
    keys: new SshKeys(controlPlane, auth.ssh_key_max_idle_days, now),
    audit,
    now,
    tenantOf: (sessionId) => hub.tenantOf(sessionId),
  });
});

const REFUSALS = { 401: "authentication required", 429: "too many requests" };

/** Whoever a pass let in; nobody at the door `key` for a key that opens nothing. */
export type Admitted = Pick<RouteCall, "principal"> & { gateway: GatewayLogin | null };

/**
 * Judge the pass that a request carries; nothing if it carries none.
 *
 * A request with a pass is never judged by anything else it brings, and with a
 * pass that is no good, or away from the doors, it is refused.
 *
 * @param method `WS` for an upgrade.
 */
export async function admitThroughGateway(
  app: AppServices,
  { headers, clientAddress = "" }: Caller,
  method: string,
  path: string,
  nobody: ServerPrincipal,
): Promise<Admitted | Response | undefined> {
  const logins = gatewayLoginsOf(app);
  // Two headers of the name are joined by now. No credentials hold a comma.
  const authorization = headers.get("authorization")?.split(", ") ?? [];
  if (logins === undefined || !carriesPass(authorization)) {
    return undefined;
  }
  try {
    const gateway = await logins.admit({
      authorization,
      otherCredentials: headers.get("cookie") !== null || headers.get("x-api-key") !== null,
      at: doorOf(method, decodedPath(path)),
      peer: clientAddress,
    });
    return { gateway, principal: gateway === null ? nobody : gatewayPrincipal(gateway) };
  } catch (error) {
    if (!(error instanceof KnockRefusedError)) {
      throw error;
    }
    const { status } = error;
    const surface = method === "WS" ? "ws" : "http";
    (app.logger ?? getLogger("provide.uterm.server.auth")).info({ status, surface }, "gateway_login_refused");
    app.hub.store.metric(`auth_failures_${surface}_total`);
    const challenge = surface === "ws" && status === 401 ? { "WWW-Authenticate": "Bearer" } : {};
    return refusal(status, REFUSALS[status], challenge as Record<string, string>);
  }
}

/** Let the SSH keys of whoever just signed in follow them. */
export async function followSignIn(app: AppServices, { headers }: Caller, principal: ServerPrincipal): Promise<void> {
  // An API key is no sign-in, whatever name an identity provider gives its holder.
  if (headers.get("x-api-key") !== null) {
    return;
  }
  try {
    await gatewayLoginsOf(app)?.keys.signedIn(principal);
  } catch (error) {
    // Their request goes on. The next one tries again.
    app.hub.logger.error({ error }, "ssh_keys_sign_in_failed");
  }
}

/** The conversation of `login`, which ends as soon as its key does. */
export function whileKeyOpens(app: AppServices, login: GatewayLogin, handler: SocketHandler): SocketHandler {
  return async (connection, gone) => {
    const logins = gatewayLoginsOf(app) as GatewayLogins;
    // Closed, it is read no more, and the handler gives back what it held.
    const undo = logins.watch(login, (reason) => connection.close(KEY_ENDED_CLOSE_CODE, reason));
    try {
      await handler(connection, gone);
    } finally {
      undo();
    }
  };
}

/** A route for whoever came with a pass; anybody else is refused, signed in or not. */
function door(
  method: "GET" | "POST",
  template: string,
  handle: (app: AppServices, login: GatewayLogin | null) => Promise<unknown>,
): FeatureRoute {
  return {
    method,
    template,
    handle: async (app, { gateway }) =>
      gateway === undefined ? refusal(401, REFUSALS[401]) : Response.json(await handle(app, gateway)),
  };
}

/** Who the person is, and the sessions they may open. */
async function sessions(app: AppServices, login: GatewayLogin): Promise<unknown> {
  const principal = gatewayPrincipal(login);
  const open: { session_id: string; display_name: string }[] = [];
  for (const session of app.registry.statuses()) {
    if (await mayRead(app, principal, session)) {
      open.push({ session_id: session.session_id, display_name: session.display_name });
    }
  }
  return {
    subject: principal.subject_id,
    role: login.role,
    sessions: open.sort((left, right) => (left.session_id < right.session_id ? -1 : 1)),
  };
}

const DOORS = [
  door("POST", "/api/gateway/key", async (_app, login) => ({ known: login !== null })),
  // Nobody comes here without a login: that is for the door `key` alone.
  door("GET", "/api/gateway/sessions", (app, login) => sessions(app, login as GatewayLogin)),
];

/** The doors of the gateways, and the end of what they opened. */
export const GATEWAYS: ServerFeature = {
  mounted: (app) => (gatewayLoginsOf(app) === undefined ? [] : DOORS),
  services: [
    every("gateway_recheck", RECHECK_EVERY_S, async (app) => {
      await gatewayLoginsOf(app)?.recheck();
    }),
  ],
};
