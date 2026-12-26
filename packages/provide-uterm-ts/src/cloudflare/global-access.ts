//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the handlers have in common that the Worker answers with by itself.
 *
 * Whoever gets to one has been let in, and has a role that the route takes.
 */

import { randomBytes } from "node:crypto";
import type { CloudflareConfig } from "./config.ts";
import { jsonResponse } from "./http.ts";
import { isAdmin, type Principal } from "./jwt.ts";
import type { SessionRegistryKV } from "./registry.ts";
import { SHELL_PREFIX } from "./session-id.ts";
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

/** The answer of a deployment that has no registry. */
export const noRegistry = (): Response => jsonResponse({ error: "SESSION_REGISTRY not configured" }, 500);

/** The connector that is a shell in the session's own object. */
const SHELL = "ushell";

/** Whether somebody may have a session made that connects in this way. A shell reaches the whole deployment. */
export const mayConnectBy = (connectorType: unknown, principal: Principal): boolean =>
  connectorType !== SHELL || isAdmin(principal);

/** Make a session for a worker to come to. It is the caller's, and private. */
export async function createSession(
  kv: SessionRegistryKV,
  principal: Principal,
  described: { connector_type: unknown } & Record<string, unknown>,
): Promise<Response> {
  const prefix = described.connector_type === SHELL ? SHELL_PREFIX : "connect-";
  const sessionId = `${prefix}${randomBytes(SESSION_ID_BYTES).toString("hex")}`;
  const entry = {
    display_name: sessionId,
    ...described,
    session_id: sessionId,
    created_at: wallNow(),
    lifecycle_state: "waiting",
    connected: false,
    auto_start: false,
    recording_available: false,
    owner: principal.subjectId,
    tenant_id: principal.tenantId ?? null,
    visibility: "private",
    last_error: null,
  };
  await kv.put(`session:${sessionId}`, JSON.stringify({ ...entry, hijacked: false }));
  return jsonResponse({ ...entry, url: `/app/session/${sessionId}` });
}
