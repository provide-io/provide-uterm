//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Logins on other hosts, shown as sessions for as long as they last.
 *
 * Port of `provide.uterm.cloudflare.api._pam`. The PAM module of a host tells a
 * bridge there of every login, and that one tells it here. There is nothing to
 * see in such a session: capturing what is on the terminal takes a server on
 * the host itself.
 */

import { getLogger } from "@provide-io/telemetry";
import { parseJson } from "../control-channel/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { bodyProblem, readText } from "./body.ts";
import type { GlobalHandler } from "./global-access.ts";
import { jsonResponse } from "./http.ts";
import { reaches } from "./jwt.ts";
import { readIfEntry } from "./registry.ts";
import { tellSession } from "./session-stub.ts";
import { type WorkerEnv, wallNow } from "./workerd.ts";

const FIELDS = { event: "string", username: "string", tty: "string", mode: "string" } as const;

/** What a terminal is called in a session's id: `3` for `/dev/pts/3`. */
function ttySlug(tty: string): string {
  const name = tty.slice(tty.lastIndexOf("/") + 1);
  return name.replace(/[^a-zA-Z0-9]+/g, "-").replace(/^-|-$/g, "") || "tty";
}

const refused = (status: number, error: string, more: Record<string, unknown> = {}): Response =>
  jsonResponse({ error, ...more }, status);

/**
 * Tell the session's object of a login, before anybody gets there.
 *
 * The id does not say of which tenant it is. So what the object has may be
 * another's, whose login ended.
 */
async function isTold(url: string, env: WorkerEnv, entry: { session_id: string }): Promise<boolean> {
  const { session_id: id } = entry;
  try {
    return (await tellSession(env, url, id, "login", entry))?.status === 200;
  } catch (error) {
    getLogger("provide.uterm.cloudflare").warn({ error: diagnosticCode(error) }, "worker_login_notification_failed");
    return false;
  }
}

/** Take note of a login, or of its end. */
export const ingestPamEvent: GlobalHandler = async ({ request, env, principal }) => {
  const text = await readText(request);
  if (text === undefined) {
    return refused(413, "request body too large");
  }
  let body: unknown;
  try {
    body = parseJson(text);
  } catch {
    return refused(400, "invalid_json");
  }
  const problem = bodyProblem(body, FIELDS);
  if (problem !== undefined) {
    return refused(422, problem);
  }
  const { event, username, tty, mode } = body as Partial<Record<keyof typeof FIELDS, string | null>>;
  if (event !== "open" && event !== "close") {
    return refused(422, "unknown_event", { event: event ?? "" });
  }
  if (!username) {
    return refused(422, "missing_username");
  }

  const sessionId = `pam-${username}-${ttySlug(tty ?? "")}`;
  const key = `session:${sessionId}`;
  let there: Record<string, unknown> | undefined;
  try {
    there = await readIfEntry(env.SESSION_REGISTRY, sessionId);
  } catch {
    return refused(503, "registry_unavailable");
  }
  const isTheirs = there === undefined || reaches(principal, { ...there, session_id: sessionId });
  if (event === "close") {
    // The login of another tenant's host has not ended.
    if (isTheirs) {
      await env.SESSION_REGISTRY?.delete(key);
    }
    return jsonResponse({ ok: true, session_id: sessionId, action: "deleted" });
  }
  if (!isTheirs) {
    return refused(409, `session already exists: ${sessionId}`);
  }
  const entry = {
    session_id: sessionId,
    display_name: `${username} (${tty || "pam"})`,
    created_at: wallNow(),
    connector_type: "shell",
    lifecycle_state: "running",
    input_mode: "open",
    connected: true,
    auto_start: false,
    tags: ["pam", mode || "notify", username],
    recording_enabled: false,
    recording_available: false,
    owner: username,
    // Whoever administers all of them may report again what is of one tenant.
    tenant_id: (there === undefined ? principal.tenantId : there.tenant_id) ?? null,
    visibility: "operator",
    last_error: null,
    hijacked: false,
  };
  if (env.SESSION_REGISTRY !== undefined) {
    if (!(await isTold(request.url, env, entry))) {
      return refused(503, "session_unreachable");
    }
    await env.SESSION_REGISTRY.put(key, JSON.stringify(entry));
  }
  return jsonResponse({ ok: true, session_id: sessionId, action: "created" });
};
