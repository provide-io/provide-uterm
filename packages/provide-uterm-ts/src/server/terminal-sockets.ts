//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The two terminal sockets: the one workers connect to, and the one browsers do. */

import { type BrowserRole, type ResumeSession, workerArrival } from "../hub/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { browserRoleFor, canReadSession, isAdmin } from "./authorization.ts";
import { type AppServices, malformedId, type RouteCall, type ServerFeature } from "./feature.ts";
import type { SessionRegistry } from "./session-registry.ts";
import { VIEWER_REVOKED_CLOSE_CODE, VIEWER_REVOKED_REASON } from "./viewer-revocation.ts";
import { serveBrowser } from "./ws/browser-socket.ts";
import type { SocketHandler } from "./ws/connection.ts";
import { serveWorker } from "./ws/worker-socket.ts";

/** What a browser is told that may not be here. Not whether there is a session. */
const NOT_ALLOWED = "insufficient privileges";

/**
 * What a browser of `principal` may be in a session, or nothing when it may not be in it.
 *
 * A worker that connected without a session behind it has no owner and no
 * visibility to go by, so only a global admin may watch it, unless the
 * deployment lets others.
 */
export function terminalRole(app: AppServices, principal: ServerPrincipal, workerId: string): BrowserRole | undefined {
  const session = app.registry.definition(workerId);
  if (session === undefined) {
    if (isAdmin(principal)) {
      return "admin";
    }
    if (app.allowAdhocBrowserObservers !== true) {
      return undefined;
    }
    return principal.roles.has("operator") ? "operator" : "viewer";
  }
  if (!canReadSession(principal, session) || app.revocations.revoked(principal, workerId)) {
    return undefined;
  }
  return browserRoleFor(principal, session);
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
      const role = app.testMode === true ? "admin" : terminalRole(app, principal, workerId);
      if (role === undefined) {
        connection.close(1008, NOT_ALLOWED);
        return;
      }
      const dismissed = () =>
        app.revocations.revoked(principal, workerId)
          ? { code: VIEWER_REVOKED_CLOSE_CODE, reason: VIEWER_REVOKED_REASON }
          : undefined;
      await serveBrowser(app.hub, workerId, connection, principal, role, dismissed, clientAddress);
    })
  );
}

export const TERMINAL_SOCKETS: ServerFeature = {
  sockets: [
    { template: "/ws/worker/{worker_id}/term", open: openWorker },
    { template: "/ws/browser/{worker_id}/term", open: openBrowser },
  ],
};
