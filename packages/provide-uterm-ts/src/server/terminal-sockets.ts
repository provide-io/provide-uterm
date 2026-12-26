//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The two terminal sockets: the one workers connect to, and the one browsers do. */

import { type BrowserRole, type ResumeSession, withTimeout, workerArrival } from "../hub/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { type AppServices, malformedId, type RouteCall, type ServerFeature } from "./feature.ts";
import { mayRead } from "./session-access.ts";
import type { SessionRegistry } from "./session-registry.ts";
import { VIEWER_REVOKED_CLOSE_CODE, VIEWER_REVOKED_REASON } from "./viewer-revocation.ts";
import { serveBrowser } from "./ws/browser-socket.ts";
import type { SocketHandler } from "./ws/connection.ts";
import { serveWorker } from "./ws/worker-socket.ts";

/** How long it may take to find out what a browser may be, all questions together. */
const ROLE_RESOLUTION_TIMEOUT_S = 5;

/** What a browser is told that may not be here. Not whether there is a session. */
const NOT_ALLOWED = "insufficient privileges";

/** What a browser is in a session, and whether it is there to watch and has no part in it. */
export interface TerminalStanding {
  role: BrowserRole;
  onlyWatches: boolean;
}

/**
 * What a browser of `principal` may be in a session, or nothing when it may not be in it.
 *
 * A worker that connected without a session behind it has no owner and no
 * visibility to go by, so only an admin of the whole server may watch it,
 * unless the deployment lets others. It is of no tenant, so whoever has one at
 * most watches it.
 */
export async function terminalRole(
  app: AppServices,
  principal: ServerPrincipal,
  workerId: string,
): Promise<TerminalStanding | undefined> {
  const { authorization } = app.hub;
  const session = app.registry.definition(workerId);
  if (session === undefined) {
    const isHere = principal.tenant_id === null;
    if (isHere && (await authorization.isAdmin(principal))) {
      return { role: "admin", onlyWatches: false };
    }
    if (app.allowAdhocBrowserObservers !== true) {
      return undefined;
    }
    return { role: isHere && principal.roles.has("operator") ? "operator" : "viewer", onlyWatches: !isHere };
  }
  if (!(await mayRead(app, principal, session))) {
    return undefined;
  }
  const onlyWatches = !(await authorization.reaches(principal, session));
  return { role: await authorization.browserRole(principal, session), onlyWatches };
}

/** Whether the session a resume token was made for is the one that is there now. */
export function resumesInto(registry: SessionRegistry, { workerId, createdAt }: ResumeSession): boolean {
  const session = registry.definition(workerId);
  // Deleted and made again it is another session, whoever had the old one.
  return session !== undefined && Date.parse(session.created_at) / 1000 <= createdAt;
}

function openWorker(app: AppServices, { params, request }: RouteCall): SocketHandler | Response {
  const workerId = params.worker_id as string;
  const arrival = workerArrival();
  return (
    malformedId(workerId) ??
    ((connection) => serveWorker(app.hub, workerId, connection, request.headers.get("authorization"), arrival))
  );
}

function openBrowser(app: AppServices, { params, principal, clientAddress }: RouteCall): SocketHandler | Response {
  const workerId = params.worker_id as string;
  return (
    malformedId(workerId) ??
    (async (connection) => {
      // Decided once the connection is there, so that the refusal is one a page
      // can read: a refused upgrade tells it nothing.
      let standing: TerminalStanding | undefined;
      try {
        standing =
          app.testMode === true
            ? { role: "admin", onlyWatches: false }
            : await withTimeout(terminalRole(app, principal, workerId), ROLE_RESOLUTION_TIMEOUT_S);
      } catch {
        app.hub.logger.warn({ worker_id: workerId }, "resolve_browser_role_timeout");
        app.hub.store.metric("browser_role_resolution_timeout");
        connection.close(1008, "browser role resolution failed");
        return;
      }
      if (standing === undefined) {
        connection.close(1008, NOT_ALLOWED);
        return;
      }
      const dismissed = () =>
        app.revocations.revoked(principal, workerId)
          ? { code: VIEWER_REVOKED_CLOSE_CODE, reason: VIEWER_REVOKED_REASON }
          : undefined;
      const { role, onlyWatches } = standing;
      await serveBrowser(app.hub, workerId, connection, principal, role, dismissed, clientAddress, onlyWatches);
    })
  );
}

export const TERMINAL_SOCKETS: ServerFeature = {
  sockets: [
    { template: "/ws/worker/{worker_id}/term", open: openWorker },
    { template: "/ws/browser/{worker_id}/term", open: openBrowser },
  ],
};
