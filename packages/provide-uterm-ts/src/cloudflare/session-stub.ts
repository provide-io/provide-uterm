//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** How the Worker asks the Durable Object that a session lives in. */

import { jsonResponse } from "./http.ts";
import { isAdminOf, isOwnerOf, type Principal } from "./jwt.ts";
import { deleteKvSession, readIfEntry } from "./registry.ts";
import {
  INVITE_REDEEM_HEADER,
  INVITE_REDEEM_PREFIX,
  INVITE_REDEEM_PROVENANCE,
  type InternalAction,
} from "./session-fetch.ts";
import type { WorkerEnv } from "./workerd.ts";

/** What is answered for a session that is not there any more. */
const NOT_FOUND = 404;

/** Have a session's own object answer somebody. */
export async function askSession(request: Request, env: WorkerEnv, sessionId: string): Promise<Response> {
  const namespace = env.SESSION_RUNTIME;
  if (namespace === undefined) {
    return jsonResponse({ error: "SESSION_RUNTIME binding missing" }, 500);
  }
  // By this header the Worker makes itself known, and nobody else.
  const headers = new Headers(request.headers);
  headers.delete(INVITE_REDEEM_HEADER);
  return await namespace.get(namespace.idFromName(sessionId)).fetch(new Request(request, { headers }));
}

/**
 * Ask a session's object for something that nobody but the Worker may.
 *
 * @param url Any URL of the deployment. The object does not look at its host.
 */
export async function tellSession(
  { SESSION_RUNTIME: namespace }: WorkerEnv,
  url: string,
  sessionId: string,
  action: InternalAction,
  body: Record<string, unknown>,
): Promise<Response | undefined> {
  const asked = new Request(new URL(`${INVITE_REDEEM_PREFIX}${encodeURIComponent(sessionId)}/${action}`, url), {
    method: "POST",
    headers: { [INVITE_REDEEM_HEADER]: INVITE_REDEEM_PROVENANCE },
    body: JSON.stringify(body),
  });
  return await namespace?.get(namespace.idFromName(sessionId)).fetch(asked);
}

/**
 * Delete a session for somebody, if its object lets them.
 *
 * The entry goes last: a session that is not erased goes on being listed. One
 * that was erased before has nothing to be listed for. But that it is not there
 * is also what somebody hears who does not reach it, so then the entry goes
 * only for those who may delete what it says is there.
 */
export async function deleteSession(
  request: Request,
  env: WorkerEnv,
  sessionId: string,
  principal: Principal,
): Promise<Response> {
  const response = await askSession(request, env, sessionId);
  if (response.ok || (response.status === NOT_FOUND && (await mayDeleteEntry(env, sessionId, principal)))) {
    await deleteKvSession(env, sessionId);
  }
  return response;
}

/** Whether the session that the registry has under an id is somebody's to delete. */
async function mayDeleteEntry(env: WorkerEnv, sessionId: string, principal: Principal): Promise<boolean> {
  const session = { ...(await readIfEntry(env.SESSION_REGISTRY, sessionId)), session_id: sessionId };
  return isOwnerOf(principal, session) || isAdminOf(principal, session);
}
