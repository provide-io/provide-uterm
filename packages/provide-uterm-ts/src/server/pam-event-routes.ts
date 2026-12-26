//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `POST /api/pam-events`: the logins of another server.
 *
 * Port of `provide.uterm.server.routes.pam_events`. It makes or removes the
 * session that stands for a login here, and passes nothing on: that would make
 * a loop of two servers.
 */

import { pyTruthy } from "../connectors/index.ts";
import { pyStr } from "../pycompat/index.ts";
import { type AppServices, type RouteCall, refusal, type ServerFeature, sharedRoute } from "./feature.ts";
import { ttySlug } from "./pam/logins.ts";
import { readableJson } from "./request-body.ts";
import { answered, INSUFFICIENT_PRIVILEGES, tenantNamed } from "./session-access.ts";
import { SessionConflictError } from "./session-lifecycle.ts";

const wrong = (status: number, error: string, more: Record<string, string> = {}) =>
  Response.json({ error, ...more }, { status });

async function ingest(app: AppServices, { principal, request }: RouteCall): Promise<Response> {
  const { hub, registry, sessions } = app;
  const { authorization } = hub;
  if (!(principal.roles.has("operator") || (await authorization.isAdmin(principal)))) {
    return refusal(403, "insufficient role privileges");
  }
  if (!(await authorization.canCreateSession(principal))) {
    return refusal(403, INSUFFICIENT_PRIVILEGES);
  }
  const body = await readableJson(request);
  if (body instanceof Response) {
    return body;
  }
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    return wrong(400, "invalid_json");
  }
  const given = body as Readonly<Record<string, unknown>>;
  const named = tenantNamed(given);
  if (named !== undefined) {
    return named;
  }
  /** What is under `field`, as Python's `str(body.get(field) or "")` has it. */
  const text = (field: string) => (pyTruthy(given[field] ?? null) ? pyStr(given[field]) : "");
  const event = text("event");
  if (event !== "open" && event !== "close") {
    return wrong(422, "unknown_event", { event });
  }
  const username = text("username");
  if (username === "") {
    return wrong(422, "missing_username");
  }
  const tty = text("tty");
  const sessionId = `pam-${username}-${ttySlug(tty)}`;
  /** Whether there is a session of that login, and of the caller's tenant. */
  const isTheirs = async () => {
    const login = registry.definition(sessionId);
    return login !== undefined && (await authorization.belongs(principal, login));
  };
  if (event === "close") {
    // One of another tenant is not there for them: its login has not ended.
    if (await isTheirs()) {
      await sessions.remove(sessionId);
    }
    return Response.json({ ok: true, session_id: sessionId, action: "deleted" });
  }
  return answered(async () => {
    try {
      await sessions.create({
        session_id: sessionId,
        display_name: `${username} (${tty || "pam"})`,
        connector_type: "shell",
        connector_config: {},
        input_mode: "open",
        auto_start: false,
        // It ends with the login, not when its last viewer leaves.
        ephemeral: false,
        tags: ["pam", text("mode") || "notify", username],
        recording_enabled: false,
        owner: username,
        tenant_id: principal.tenant_id,
        visibility: "operator",
      });
    } catch (error) {
      // Told twice of a login, it is as well as once.
      if (!(error instanceof SessionConflictError && (await isTheirs()))) {
        throw error;
      }
    }
    return { ok: true, session_id: sessionId, action: "created" };
  });
}

export const PAM_EVENTS_OF_OTHERS: ServerFeature = { routes: [sharedRoute("pam_events.ingest", ingest)] };
