//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the Worker answers by itself, out of the registry.
 *
 * Port of the session handlers of `provide.uterm.cloudflare.entry.handlers`.
 * Whoever gets here has been let in; what they may see is decided here.
 */

import { parseJson } from "../control-channel/index.ts";
import { validateGlobalCapabilities } from "./api-dispatch.ts";
import { bodyProblem, readBody, readText } from "./body.ts";
import { createSession, type GlobalHandler, mayConnectBy, noRegistry } from "./global-access.ts";
import { jsonResponse } from "./http.ts";
import { isAdmin, isAdminOf, type Principal } from "./jwt.ts";
import { ingestPamEvent } from "./pam-events.ts";
import { PROFILE_CAPABILITIES } from "./profiles.ts";
import { listKeys, listKvSessions, readKvSession, SESSION_KEY_PREFIX, type SessionRegistryKV } from "./registry.ts";
import { isAShell } from "./session-id.ts";
import { deleteSession } from "./session-stub.ts";
import { TUNNEL_CAPABILITIES } from "./tunnel-routes.ts";
import type { WorkerEnv } from "./workerd.ts";

/** Whether somebody may see that a session is there. */
function maySee(session: Record<string, unknown>, principal: Principal): boolean {
  const { visibility } = session;
  const id = String(session.session_id);
  return (
    isAdmin(principal) ||
    (!isAShell(id) &&
      (isAdminOf(principal, id) ||
        session.owner === principal.subjectId ||
        visibility === "public" ||
        (visibility === "operator" && principal.roles.includes("operator"))))
  );
}

/** The sessions that the caller may see. */
const listSessions: GlobalHandler = async ({ env, principal }) => {
  const sessions = await listKvSessions(env);
  return jsonResponse(
    sessions.filter((session) => maySee(session, principal)),
    200,
    { "X-Sessions-Scope": env.SESSION_REGISTRY === undefined ? "local" : "fleet" },
  );
};

/** A Worker makes no sessions: it cannot start what they show. `/api/connect` describes one for a worker to come to. */
const makeSession: GlobalHandler = async () =>
  jsonResponse({ error: "session_create_unsupported", supported: false }, 501);

/** The states that sessions can be chosen by. */
const STATES = ["error", "running", "starting", "stopped"];

/**
 * The state that the sessions are in which are to go, or an empty one for all of them.
 *
 * Only an empty filter means all: a body that cannot be read, or that says more
 * than is known here, is no order to delete everything.
 */
async function chosenState(request: Request): Promise<string | Response> {
  const refuse = (error: string, status = 422) => jsonResponse({ error }, status);
  const text = await readText(request);
  if (text === undefined) {
    return refuse("request body too large", 413);
  }
  let body: unknown;
  try {
    body = parseJson(text);
  } catch {
    // Nor is it an object then.
  }
  const problem = bodyProblem(body, {});
  if (problem !== undefined) {
    return refuse(problem);
  }
  const { filter, ...beside } = body as { filter?: unknown };
  if (bodyProblem(filter, {}) !== undefined) {
    return refuse("filter must be an object");
  }
  if (Object.keys(beside).length > 0) {
    return refuse("nothing but filter may be given");
  }
  const { state, ...others } = filter as { state?: unknown };
  if (Object.keys(others).length > 0) {
    // The edge does not know since when a session has been stopped.
    return refuse("sessions can only be filtered by state");
  }
  if (state === undefined) {
    return "";
  }
  return STATES.includes(state as string) ? (state as string) : refuse(`state must be one of ${STATES.join(", ")}`);
}

/** Whether a session's entry says that it is in a state. */
async function isIn(state: string, kv: SessionRegistryKV, id: string): Promise<boolean> {
  try {
    return (await readKvSession(kv, id))?.lifecycle_state === state;
  } catch (error) {
    if (error instanceof SyntaxError) {
      return false;
    }
    throw error;
  }
}

/** Have a session's own object delete it. @returns Whether it is gone. */
async function removeSession(request: Request, env: WorkerEnv, id: string): Promise<boolean> {
  const headers = new Headers(request.headers);
  // Of a body that is not passed on.
  headers.delete("Content-Length");
  headers.delete("Content-Type");
  const url = new URL(`/api/sessions/${encodeURIComponent(id)}`, request.url);
  try {
    const { ok, status } = await deleteSession(new Request(url, { method: "DELETE", headers }), env, id);
    return ok || status === 404;
  } catch (error) {
    console.warn(`session not deleted session_id=${id}: ${(error as Error).message}`);
    return false;
  }
}

/** Delete every session there is, or those in one state, for which the route wants an admin. */
const deleteSessions: GlobalHandler = async ({ request, env }) => {
  const kv = env.SESSION_REGISTRY;
  if (kv === undefined) {
    return noRegistry();
  }
  const state = await chosenState(request);
  if (typeof state !== "string") {
    return state;
  }
  let deleted = 0;
  const failed: string[] = [];
  for (const key of await listKeys(kv, SESSION_KEY_PREFIX)) {
    const id = key.slice(SESSION_KEY_PREFIX.length);
    if (state !== "" && !(await isIn(state, kv, id))) {
      continue;
    }
    if (await removeSession(request, env, id)) {
      deleted += 1;
    } else {
      failed.push(id);
    }
  }
  return jsonResponse({ ok: failed.length === 0, deleted, ...(failed.length > 0 && { failed }) });
};

/** Make a session for a worker to come to. It is the caller's, and private. */
const connect: GlobalHandler = async ({ request, env, principal }) => {
  const { fields, refusal } = await readBody(request, {
    connector_type: "string",
    display_name: "string",
    input_mode: "string",
    tags: "strings",
  });
  if (refusal !== undefined) {
    return refusal;
  }
  const kv = env.SESSION_REGISTRY;
  if (kv === undefined) {
    return noRegistry();
  }
  const connectorType = fields.connector_type || "shell";
  if (!mayConnectBy(connectorType, principal)) {
    return jsonResponse({ error: "forbidden" }, 403);
  }
  return await createSession(kv, principal, {
    ...(fields.display_name ? { display_name: fields.display_name } : {}),
    connector_type: connectorType,
    input_mode: fields.input_mode || "open",
    tags: fields.tags ?? [],
    recording_enabled: true,
  });
};

/** What the Worker answers for, by capability. */
export const FLEET_CAPABILITIES: Readonly<Record<string, GlobalHandler>> = {
  "sessions.list": listSessions,
  "sessions.create": makeSession,
  "sessions.bulk_delete": deleteSessions,
  "tunnels.connect": connect,
  "pam_events.ingest": ingestPamEvent,
  ...PROFILE_CAPABILITIES,
  ...TUNNEL_CAPABILITIES,
};
validateGlobalCapabilities(FLEET_CAPABILITIES);
