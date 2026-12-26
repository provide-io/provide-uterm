//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The two terminal sockets: the one workers connect to, and the one browsers do. */

import { type ResumeSession, withTimeout, workerArrival } from "../hub/index.ts";
import { type AppServices, malformedId, type RouteCall, type ServerFeature } from "./feature.ts";
import { visitsOf } from "./open-doors.ts";
import { INSUFFICIENT_PRIVILEGES, type TerminalStanding, terminalStanding } from "./session-access.ts";
import type { SessionRegistry } from "./session-registry.ts";
import type { Visit } from "./withdrawal.ts";
import { serveBrowser } from "./ws/browser-socket.ts";
import type { SocketHandler } from "./ws/connection.ts";
import { serveWorker } from "./ws/worker-socket.ts";

/** How long it may take to find out what a browser may be, all questions together. */
const ROLE_RESOLUTION_TIMEOUT_S = 5;

/** Whether the session a resume token was made for is the one that is there now. */
export function resumesInto(registry: SessionRegistry, { workerId, createdAt }: ResumeSession): boolean {
  const session = registry.definition(workerId);
  // Deleted and made again it is another session, whoever had the old one. One
  // of the configuration is the same after every start, though it is made anew.
  return (
    session !== undefined && (registry.isConfigured(workerId) || Date.parse(session.created_at) / 1000 <= createdAt)
  );
}

function openWorker(app: AppServices, { params, request }: RouteCall): SocketHandler | Response {
  const workerId = params.worker_id as string;
  const arrival = workerArrival();
  return (
    malformedId(workerId) ??
    ((connection) => serveWorker(app.hub, workerId, connection, request.headers.get("authorization"), arrival))
  );
}

/** Every admin there is, as the tests' own way in has it. */
const TEST_STANDING: TerminalStanding = { role: "admin", onlyWatches: false };

function openBrowser(app: AppServices, call: RouteCall): SocketHandler | Response {
  const { params, principal, share, clientAddress } = call;
  const workerId = params.worker_id as string;
  // Present, because the socket names a door.
  const visit = call.visit as Visit;
  return (
    malformedId(workerId) ??
    (async (connection) => {
      const session = app.registry.definition(workerId);
      // Decided once the connection is there, so that the refusal is one a page
      // can read: a refused upgrade tells it nothing.
      let standing: TerminalStanding | undefined;
      try {
        const allowAdhoc = app.allowAdhocBrowserObservers === true;
        standing =
          app.testMode === true
            ? TEST_STANDING
            : await withTimeout(
                terminalStanding(app.hub.authorization, principal, session, allowAdhoc),
                ROLE_RESOLUTION_TIMEOUT_S,
              );
      } catch {
        app.hub.logger.warn({ worker_id: workerId }, "resolve_browser_role_timeout");
        app.hub.store.metric("browser_role_resolution_timeout");
        connection.close(1008, "browser role resolution failed");
        return;
      }
      if (standing === undefined) {
        // Not whether there is a session.
        connection.close(1008, INSUFFICIENT_PRIVILEGES);
        return;
      }
      const { role, onlyWatches } = standing;
      Object.assign(visit, { role, onlyWatches, isAdhoc: session === undefined });
      await visitsOf(app).settle(visit);
      if (visit.end === undefined) {
        await serveBrowser(app.hub, workerId, connection, { principal, share }, role, clientAddress, onlyWatches);
      }
    })
  );
}

export const TERMINAL_SOCKETS: ServerFeature = {
  sockets: [
    { template: "/ws/worker/{worker_id}/term", open: openWorker },
    { template: "/ws/browser/{worker_id}/term", door: "terminal", open: openBrowser },
  ],
};
