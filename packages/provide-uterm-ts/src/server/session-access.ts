//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Which session a request is about, and whether the caller may.
 *
 * Existence, then privilege, and only then what the request says: a caller who
 * may not touch a session learns nothing about whether their body was right.
 */

import type { ServerPrincipal } from "../serverauth/index.ts";
import { type AuthorizableSession, canMutateSession, canReadSession } from "./authorization.ts";
import { type AppServices, type RouteCall, refusal } from "./feature.ts";
import { SessionValidationError } from "./session-body.ts";
import { SessionConflictError, UnknownSessionError } from "./session-lifecycle.ts";
import type { SessionDefinition } from "./session-status.ts";

/** What a caller is told who may not. */
export const INSUFFICIENT_PRIVILEGES = "insufficient privileges";

/** The read decision, which refuses a share viewer whose access was taken back. */
export function mayRead(app: AppServices, principal: ServerPrincipal, session: AuthorizableSession): boolean {
  return canReadSession(principal, session) && !app.revocations.revoked(principal, session.session_id);
}

/** The session a request names, if `may` lets the caller at it, or the refusal. */
function sessionFor(
  app: AppServices,
  call: RouteCall,
  may: (session: SessionDefinition) => boolean,
): SessionDefinition | Response {
  const sessionId = call.params.session_id as string;
  const session = app.registry.definition(sessionId);
  if (session === undefined) {
    return refusal(404, `unknown session: ${sessionId}`);
  }
  return may(session) ? session : refusal(403, INSUFFICIENT_PRIVILEGES);
}

/** The session a request reads. */
export function readableSession(app: AppServices, call: RouteCall): SessionDefinition | Response {
  return sessionFor(app, call, (session) => mayRead(app, call.principal, session));
}

/** The session a request changes, which takes `capability`. */
export function changeableSession(app: AppServices, call: RouteCall, capability: string): SessionDefinition | Response {
  return sessionFor(app, call, (session) => canMutateSession(call.principal, session, capability));
}

/** What `work` comes to as an answer, with what is wrong with the request as a refusal. */
export async function answered(work: () => Promise<unknown>): Promise<Response> {
  try {
    return Response.json(await work());
  } catch (error) {
    if (error instanceof SessionValidationError) {
      return refusal(422, error.message);
    }
    if (error instanceof SessionConflictError) {
      return refusal(409, error.message);
    }
    if (error instanceof UnknownSessionError) {
      return refusal(404, error.message);
    }
    throw error;
  }
}
