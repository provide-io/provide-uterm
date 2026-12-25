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

import { randomBytes } from "node:crypto";
import { readBody } from "./body.ts";
import type { CloudflareConfig } from "./config.ts";
import { jsonResponse } from "./http.ts";
import type { Principal } from "./jwt.ts";
import { listKvSessions, listSessionKeys } from "./registry.ts";
import { type WorkerEnv, wallNow } from "./workerd.ts";

/** What a handler has to go by. */
export interface GlobalRequest {
  request: Request;
  env: WorkerEnv;
  config: CloudflareConfig;
  principal: Principal;
  params: Readonly<Record<string, string>>;
}

/** Answers for one capability. */
export type GlobalHandler = (asked: GlobalRequest) => Promise<Response>;

/** How many random bytes a new session's id has. */
const SESSION_ID_BYTES = 6;

const noRegistry = (): Response => jsonResponse({ error: "SESSION_REGISTRY not configured" }, 500);

/** Whether somebody may see that a session is there. */
function maySee(session: Record<string, unknown>, { subjectId, roles }: Principal): boolean {
  const { visibility = "public" } = session;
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
  const keys = await listSessionKeys(kv);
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
  const connectorType = fields.connector_type || "shell";
  const prefix = connectorType === "ushell" ? "ushell" : "connect";
  const sessionId = `${prefix}-${randomBytes(SESSION_ID_BYTES).toString("hex")}`;
  const entry = {
    session_id: sessionId,
    display_name: fields.display_name || sessionId,
    created_at: wallNow(),
    connector_type: connectorType,
    lifecycle_state: "waiting",
    input_mode: fields.input_mode || "open",
    connected: false,
    auto_start: false,
    tags: fields.tags ?? [],
    recording_enabled: true,
    recording_available: false,
    owner: principal.subjectId,
    visibility: "private",
    last_error: null,
  };
  await kv.put(`session:${sessionId}`, JSON.stringify({ ...entry, hijacked: false }));
  return jsonResponse({ ...entry, url: `/app/session/${sessionId}` });
};

/** What the Worker answers for, by capability. */
export const FLEET_CAPABILITIES: Readonly<Record<string, GlobalHandler>> = {
  "sessions.list": listSessions,
  // The Worker makes no sessions this way, and answers with the ones there are.
  "sessions.create": listSessions,
  "sessions.bulk_delete": deleteSessions,
  "tunnels.connect": connect,
};
