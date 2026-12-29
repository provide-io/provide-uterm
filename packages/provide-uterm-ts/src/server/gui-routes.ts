//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Graphical consoles over HTTP: attaching one to a session, looking at it, and
 * acting on it through the session's lease.
 *
 * What answers is `gui/routes.ts`. Who gets that far is decided here, as the
 * reference's `provide.uterm.server.app.hub_authz` does for the lease routes:
 * looking takes what reading the session takes, and the rest what taking it
 * over does.
 */

import {
  type GraphicalSession,
  type GuiDeps,
  type GuiRequest,
  guiAttach,
  guiClick,
  guiDrag,
  guiKey,
  guiScreenshot,
  guiType,
  RefusedBody,
  type RouteResponse,
} from "../gui/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import {
  type AppServices,
  type FeatureRoute,
  perApp,
  type RouteCall,
  refusal,
  type ServerFeature,
  settingsOf,
} from "./feature.ts";
import { graphicalTargetsOf } from "./graphical-target-routes.ts";
import { carryOver } from "./lease-end.ts";
import { jsonObject } from "./request-body.ts";
import { HIJACK_IN_PATH, SESSION_IN_PATH } from "./route-binding.ts";
import { INSUFFICIENT_PRIVILEGES, mayRead } from "./session-access.ts";

/** The console of each session that has one. */
const consolesOf = perApp(() => new Map<string, GraphicalSession>());

/** Let go of the console of a session, if it has one. */
function detach(app: AppServices, sessionId: string): void {
  consolesOf(app).get(sessionId)?.close?.();
  consolesOf(app).delete(sessionId);
}

const depsOf = perApp(
  (app): GuiDeps => ({
    hub: {
      async getRestSession(workerId, hijackId) {
        const lease = await app.hub.lease.getRestSession(workerId, hijackId);
        return lease === undefined
          ? null
          : { leaseExpiresAt: lease.leaseExpiresAt, acquiredBy: lease.acquiredBy ?? null };
      },
    },
    consoles: consolesOf(app),
    authz: {
      hasCapability: (principal, capability) =>
        app.hub.authorization.hasCapability(principal as ServerPrincipal, capability),
    },
    targets: graphicalTargetsOf(app),
    clock: () => ({ wall: app.hub.wallNow(), monotonic: app.hub.monotonic() }),
    blockPrivateConnectorTargets: blocksPrivate(app),
    logger: app.hub.logger,
  }),
);

/** Whether a console may not be on a private address. */
export function blocksPrivate(app: AppServices): boolean {
  return settingsOf<{ block_private_connector_targets: boolean }>(app, "security").block_private_connector_targets;
}

/** The refusal for who may not do this to the session, or nothing. */
async function kept(app: AppServices, { params, principal }: RouteCall, reads: boolean): Promise<Response | undefined> {
  const { worker_id: sessionId, hijack_id: hijackId = "0" } = params as { worker_id: string; hijack_id?: string };
  if (!SESSION_IN_PATH.test(sessionId) || !HIJACK_IN_PATH.test(hijackId)) {
    return refusal(422, "invalid route path parameters");
  }
  const session = app.registry.definition(sessionId);
  if (session === undefined || !(await app.hub.authorization.canKnowOf(principal, session))) {
    return refusal(404, `unknown session: ${sessionId}`);
  }
  // A console is part of the terminal, which a control link drives.
  const may = reads
    ? mayRead(app, principal, session)
    : app.hub.authorization.canDriveSession(principal, session, "session.control.hijack");
  return (await may) ? undefined : refusal(403, INSUFFICIENT_PRIVILEGES);
}

type Answer = (deps: GuiDeps, request: GuiRequest, workerId: string, hijackId: string) => Promise<RouteResponse>;

/** One route of a console, answered to whoever may use it. */
function route(method: FeatureRoute["method"], path: string, answer: Answer): FeatureRoute {
  return {
    method,
    template: `/worker/{worker_id}/${path}`,
    async handle(app, call) {
      const refused = await kept(app, call, method === "GET");
      if (refused !== undefined) {
        return refused;
      }
      const sent = method === "POST" ? await jsonObject(call.request) : undefined;
      const { worker_id: workerId, hijack_id: hijackId } = call.params as { worker_id: string; hijack_id: string };
      const { tenant_id: tenantId, subject_id: subjectId } = call.principal;
      const request = {
        principal: { ...call.principal, tenantId, subjectId },
        body: sent instanceof Response ? new RefusedBody(sent.status, (await sent.json()).detail) : sent,
      };
      const { status, body } = await answer(depsOf(app), request, workerId, hijackId);
      if (method === "POST" && status === 200) {
        carryOver(app, call);
      }
      return Response.json(body, { status });
    },
  };
}

/** Attach a console, unless the session went while it was dialled. */
function attaching(route: FeatureRoute): FeatureRoute {
  return {
    ...route,
    async handle(app, call) {
      const sessionId = call.params.worker_id as string;
      const life = app.registry.life(sessionId);
      const answer = await route.handle(app, call);
      if (answer.ok && app.registry.life(sessionId) !== life) {
        detach(app, sessionId);
        return Response.json({ error: "session not found" }, { status: 404 });
      }
      return answer;
    },
  };
}

export const CONSOLES: ServerFeature = {
  routes: [
    attaching(route("POST", "gui/attach", guiAttach)),
    route("GET", "hijack/{hijack_id}/gui/screenshot", guiScreenshot),
    route("POST", "hijack/{hijack_id}/gui/click", guiClick),
    route("POST", "hijack/{hijack_id}/gui/type", guiType),
    route("POST", "hijack/{hijack_id}/gui/key", guiKey),
    route("POST", "hijack/{hijack_id}/gui/drag", guiDrag),
  ],
  services: [
    (app) => async () => {
      for (const sessionId of [...consolesOf(app).keys()]) {
        detach(app, sessionId);
      }
    },
  ],
  install(app) {
    app.sessions.onRemoved.push((sessionId) => detach(app, sessionId));
    // Without a worker, a browser or a lease, nobody could look at it either.
    app.hub.registry.onRemoved.push((sessionId) => detach(app, sessionId));
  },
};
