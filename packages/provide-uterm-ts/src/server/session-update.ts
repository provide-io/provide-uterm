//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { auditEvent } from "./audit-event.ts";
import { type AppServices, type RouteCall, refusal } from "./feature.ts";
import { jsonObject } from "./request-body.ts";
import { answered, changeableSession, programsRefused, tenantNamed } from "./session-access.ts";

/** PATCH changes the current definition through the same lifecycle as internal requests. */
export async function sessionUpdate(app: AppServices, call: RouteCall): Promise<Response> {
  const session = await changeableSession(app, call, "session.control.update");
  if (session instanceof Response) {
    return session;
  }
  const body = await jsonObject(call.request);
  if (body instanceof Response) {
    return body;
  }
  const programs =
    "connector_config" in body ? await programsRefused(app, call.principal, session.connector_type) : undefined;
  const refused = programs ?? tenantNamed(body);
  if (refused !== undefined) {
    return refused;
  }
  const allowOwnerChange = "owner" in body;
  if (allowOwnerChange && !(await app.hub.authorization.isAdmin(call.principal))) {
    return refusal(403, "admin privileges required to reassign owner");
  }
  const { session_id: sessionId, owner: from } = session;
  return answered(async () => {
    try {
      return await app.sessions.update(sessionId, body, { allowOwnerChange });
    } finally {
      // Also when something after it failed: the owner is the new one.
      const to = app.registry.definition(sessionId)?.owner;
      if (allowOwnerChange && to !== undefined && to !== from) {
        auditEvent(app, call, "session.owner_change", sessionId, { from, to });
      }
    }
  });
}
