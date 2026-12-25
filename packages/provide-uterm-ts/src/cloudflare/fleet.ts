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

import { validateGlobalCapabilities } from "./api-dispatch.ts";
import { readBody } from "./body.ts";
import { createSession, type GlobalHandler, noRegistry } from "./global-access.ts";
import { jsonResponse } from "./http.ts";
import type { Principal } from "./jwt.ts";
import { ingestPamEvent } from "./pam-events.ts";
import { PROFILE_CAPABILITIES } from "./profiles.ts";
import { listKeys, listKvSessions, SESSION_KEY_PREFIX } from "./registry.ts";
import { deleteSession } from "./session-stub.ts";
import { TUNNEL_CAPABILITIES } from "./tunnel-routes.ts";

/** Whether somebody may see that a session is there. */
function maySee(session: Record<string, unknown>, { subjectId, roles }: Principal): boolean {
  const { visibility } = session;
  return (
    roles.includes("admin") ||
    session.owner === subjectId ||
    visibility === "public" ||
    (visibility === "operator" && roles.includes("operator"))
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

/**
 * Delete every session there is, for which the route wants an admin.
 *
 * Each has its own object, which erases it. Whoever is told of some that are
 * left may ask again.
 */
const deleteSessions: GlobalHandler = async ({ request, env }) => {
  const kv = env.SESSION_REGISTRY;
  if (kv === undefined) {
    return noRegistry();
  }
  const ids = (await listKeys(kv, SESSION_KEY_PREFIX)).map((key) => key.slice(SESSION_KEY_PREFIX.length));
  const left: string[] = [];
  for (const id of ids) {
    const url = new URL(`/api/sessions/${encodeURIComponent(id)}`, request.url);
    const deletion = new Request(url, { method: "DELETE", headers: request.headers });
    const { ok, status } = await deleteSession(deletion, env, id);
    if (!ok && status !== 404) {
      left.push(id);
    }
  }
  const deleted = ids.length - left.length;
  return left.length === 0
    ? jsonResponse({ ok: true, deleted })
    : jsonResponse({ error: "sessions_not_deleted", deleted, left }, 503);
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
  return await createSession(kv, principal, {
    ...(fields.display_name ? { display_name: fields.display_name } : {}),
    connector_type: fields.connector_type || "shell",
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
