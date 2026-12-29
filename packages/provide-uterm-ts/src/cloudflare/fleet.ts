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

import { getLogger } from "@provide-io/telemetry";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { validateGlobalCapabilities } from "./api-dispatch.ts";
import { bodyProblem, parsed, readBody, readText } from "./body.ts";
import { createSession, type GlobalHandler, type GlobalRequest, mayConnectBy, noRegistry } from "./global-access.ts";
import { jsonResponse } from "./http.ts";
import { isAdmin, isAdminOf, isOwnerOf, mayMake, type Principal, reaches } from "./jwt.ts";
import { recordFromOutside } from "./outsiders.ts";
import { ingestPamEvent } from "./pam-events.ts";
import { PROFILE_CAPABILITIES } from "./profiles.ts";
import { listKeys, listKvSessions, readIfEntry, SESSION_KEY_PREFIX, type SessionRegistryKV } from "./registry.ts";
import { isAShell } from "./session-id.ts";
import { deleteSession } from "./session-stub.ts";
import { TUNNEL_CAPABILITIES } from "./tunnel-routes.ts";
import { turnSettings } from "./turns.ts";

/** Whether somebody may see that a session is there. */
function maySee(session: Record<string, unknown> & { session_id: string }, principal: Principal): boolean {
  const { visibility, session_id: id } = session;
  if (isAShell(id)) {
    return isAdmin(principal);
  }
  return (
    visibility === "public" ||
    isAdminOf(principal, session) ||
    isOwnerOf(principal, session) ||
    (visibility === "operator" && principal.roles.includes("operator") && reaches(principal, session))
  );
}

/** The sessions that the caller may see. */
const listSessions: GlobalHandler = async ({ env, principal }) => {
  const sessions = (await listKvSessions(env))
    .map((session) => ({ ...session, session_id: String(session.session_id) }))
    .filter((session) => maySee(session, principal))
    .map((session) => (reaches(principal, session) ? session : recordFromOutside(session)));
  return jsonResponse(sessions, 200, { "X-Sessions-Scope": env.SESSION_REGISTRY === undefined ? "local" : "fleet" });
};

/** A Worker makes no sessions: it cannot start what they show. `/api/connect` describes one for a worker to come to. */
const makeSession: GlobalHandler = async () =>
  jsonResponse({ error: "session_create_unsupported", supported: false }, 501);

/** The states that sessions can be chosen by: the hosted server's, and that of one that no worker has come to yet. */
const STATES = ["error", "running", "starting", "stopped", "waiting"];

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
  const body = parsed(text);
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

/** Whether a session is one of those that somebody wants to be gone, and may. One that cannot be read is of no tenant. */
async function isChosen(kv: SessionRegistryKV, id: string, state: string, principal: Principal): Promise<boolean> {
  const entry = await readIfEntry(kv, id);
  return reaches(principal, { ...entry, session_id: id }) && (state === "" || entry?.lifecycle_state === state);
}

/** Have a session's own object delete it. @returns Whether it is gone. */
async function removeSession({ request, env, principal }: GlobalRequest, id: string): Promise<boolean> {
  const headers = new Headers(request.headers);
  // Of a body that is not passed on.
  headers.delete("Content-Length");
  headers.delete("Content-Type");
  const url = new URL(`/api/sessions/${encodeURIComponent(id)}`, request.url);
  try {
    const { ok, status } = await deleteSession(new Request(url, { method: "DELETE", headers }), env, id, principal);
    return ok || status === 404;
  } catch (error) {
    getLogger("provide.uterm.cloudflare").warn({ error: diagnosticCode(error) }, "worker_session_delete_failed");
    return false;
  }
}

/** Delete every session within reach, or those in one state, for which the route wants an admin. */
const deleteSessions: GlobalHandler = async (asked) => {
  const { request, env, principal } = asked;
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
    if (!(await isChosen(kv, id, state, principal))) {
      continue;
    }
    if (await removeSession(asked, id)) {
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
  const settings = turnSettings(fields);
  if (typeof settings === "string") return jsonResponse({ error: settings }, 422);
  const inputMode = fields.input_mode ?? "open";
  if (inputMode !== "open" && inputMode !== "hijack") {
    return jsonResponse({ error: "input_mode must be 'hijack' or 'open'" }, 422);
  }
  const connectorType = fields.connector_type || "shell";
  if (!mayMake(principal) || !mayConnectBy(connectorType, principal)) {
    return jsonResponse({ error: "forbidden" }, 403);
  }
  return await createSession(kv, principal, {
    ...settings,
    ...(fields.display_name ? { display_name: fields.display_name } : {}),
    connector_type: connectorType,
    input_mode: inputMode,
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
