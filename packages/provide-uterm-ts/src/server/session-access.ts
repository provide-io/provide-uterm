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
import type { AuthorizableSession } from "./authorization.ts";
import { type AppServices, type RouteCall, refusal } from "./feature.ts";
import type { Reader } from "./output-policy.ts";
import { SessionValidationError } from "./session-body.ts";
import { SessionConflictError, UnknownSessionError } from "./session-lifecycle.ts";
import type { SessionDefinition, SessionRuntimeStatus } from "./session-status.ts";

/** What a caller is told who may not. */
export const INSUFFICIENT_PRIVILEGES = "insufficient privileges";

/** The read decision, in which a tunnel link counts. */
export function mayRead(
  { hub }: AppServices,
  principal: ServerPrincipal,
  session: AuthorizableSession,
): Promise<boolean> {
  return hub.authorization.canReadSession(principal, session);
}

/** The refusal of a request that says whose something is. The server says it, by who makes it. */
export function tenantNamed(body: Readonly<Record<string, unknown>>): Response | undefined {
  return "tenant_id" in body ? refusal(422, "tenant_id is server-assigned and cannot be supplied") : undefined;
}

/**
 * The session a request names, if `may` lets the caller at it, or the refusal.
 *
 * One of another tenant is answered as one that is not there.
 */
export async function sessionFor(
  { registry, hub }: AppServices,
  { params, principal }: RouteCall,
  may: (session: SessionDefinition) => Promise<boolean>,
): Promise<SessionDefinition | Response> {
  const sessionId = params.session_id as string;
  const session = registry.definition(sessionId);
  if (session === undefined || !(await hub.authorization.canKnowOf(principal, session))) {
    return refusal(404, `unknown session: ${sessionId}`);
  }
  return (await may(session)) ? session : refusal(403, INSUFFICIENT_PRIVILEGES);
}

/** The session a request reads. */
export function readableSession(app: AppServices, call: RouteCall): Promise<SessionDefinition | Response> {
  return sessionFor(app, call, (session) => mayRead(app, call.principal, session));
}

/** Whoever asks, as a reader of one session. */
export interface SessionReader extends Reader {
  readonly principal: ServerPrincipal;
}

/** The caller of a request, as a reader of a session it may read. */
export async function readerOf(
  { hub }: AppServices,
  { principal }: RouteCall,
  session: AuthorizableSession,
): Promise<SessionReader> {
  return { principal, onlyWatches: !(await hub.authorization.reaches(principal, session)) };
}

/** What `reader` is told of a session. Whose it is, is for the people of its tenant. */
export function shownTo(reader: Reader, status: SessionRuntimeStatus): SessionRuntimeStatus {
  return reader.onlyWatches === true ? { ...status, owner: null } : status;
}

/** The session a request changes, which takes `capability`. */
export function changeableSession(
  app: AppServices,
  call: RouteCall,
  capability: string,
): Promise<SessionDefinition | Response> {
  return sessionFor(app, call, (session) =>
    app.hub.authorization.canMutateSession(call.principal, session, capability),
  );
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
