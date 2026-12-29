//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The two terminal sockets: the one workers connect to, and the one browsers do. */

import { type ResumeSession, withTimeout, workerArrival } from "../hub/index.ts";
import {
  type AppServices,
  malformedId,
  type RouteCall,
  refusal,
  type ServerFeature,
  unauthenticated,
} from "./feature.ts";
import { visitsOf } from "./open-doors.ts";
import { INSUFFICIENT_PRIVILEGES, type TerminalStanding, terminalStanding } from "./session-access.ts";
import type { SessionRegistry } from "./session-registry.ts";
import type { Visit } from "./withdrawal.ts";
import { serveBrowser } from "./ws/browser-socket.ts";
import type { SocketHandler } from "./ws/connection.ts";
import { presentedWorkerToken, serveWorker } from "./ws/worker-socket.ts";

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
  const malformed = malformedId(workerId);
  if (malformed !== undefined) {
    return malformed;
  }
  if (!app.hub.admitsWorker(presentedWorkerToken(request.headers.get("authorization")))) {
    return unauthenticated();
  }
  const arrival = workerArrival();
  return (connection) => serveWorker(app.hub, workerId, connection, arrival);
}

/** Every admin there is, as the tests' own way in has it. */
const TEST_STANDING: TerminalStanding = { role: "admin", onlyWatches: false };

async function openBrowser(app: AppServices, call: RouteCall): Promise<SocketHandler | Response> {
  const { params, principal, share, clientAddress } = call;
  const workerId = params.worker_id as string;
  const malformed = malformedId(workerId);
  if (malformed !== undefined) {
    return malformed;
  }
  // Present, because the socket names a door.
  const visit = call.visit as Visit;
  const visits = visitsOf(app);
  const { changes } = visits;
  const session = app.registry.definition(workerId);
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
    // Nobody said that they may not, so it is no 403: they may ask again.
    return refusal(503, "browser role resolution failed");
  }
  if (standing === undefined) {
    // Not whether there is a session.
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const { role, onlyWatches } = standing;
  return async (connection) => {
    // Nobody was there yet to be told of what has changed since it was decided.
    const isChanged = visits.changes !== changes;
    Object.assign(visit, { role, onlyWatches, isAdhoc: session === undefined, isChanged });
    await visits.settle(visit);
    if (visit.end === undefined) {
      await serveBrowser(app.hub, workerId, connection, { principal, share }, role, clientAddress, onlyWatches);
    }
  };
}

export const TERMINAL_SOCKETS: ServerFeature = {
  sockets: [
    { template: "/ws/worker/{worker_id}/term", open: openWorker },
    { template: "/ws/browser/{worker_id}/term", door: "terminal", open: openBrowser },
  ],
};
