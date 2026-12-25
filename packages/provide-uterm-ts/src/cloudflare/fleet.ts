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

/** Clear the registry, for which the route wants an admin. The sessions themselves go on, and come back to it. */
const deleteSessions: GlobalHandler = async ({ env }) => {
  const kv = env.SESSION_REGISTRY;
  if (kv === undefined) {
    return noRegistry();
  }
  const keys = await listKeys(kv, SESSION_KEY_PREFIX);
  for (const key of keys) {
    await kv.delete(key);
  }
  return jsonResponse({ ok: true, deleted: keys.length });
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
  // The Worker makes no sessions this way, and answers with the ones there are.
  "sessions.create": listSessions,
  "sessions.bulk_delete": deleteSessions,
  "tunnels.connect": connect,
  "pam_events.ingest": ingestPamEvent,
  ...PROFILE_CAPABILITIES,
  ...TUNNEL_CAPABILITIES,
};
validateGlobalCapabilities(FLEET_CAPABILITIES);
