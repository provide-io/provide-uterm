//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The record of who did what. */

import type { OfATenant } from "../auth/tenancy.ts";
import type { AppServices, RouteCall } from "./feature.ts";
import { UNKNOWN_CLIENT } from "./hijack-routes.ts";

/** What something was done to: a session or, by their ids with commas between, several of one tenant. */
export type Affected = OfATenant & { session_id: string };

/**
 * Write down that the caller did `action`. Port of `audit_event`.
 *
 * @param session What it was done to, by its id while the session is there. One
 *   that is gone by now is handed over as it was.
 */
export function auditEvent(
  app: AppServices,
  call: Pick<RouteCall, "principal" | "clientAddress">,
  action: string,
  session: string | Affected,
  detail: Readonly<Record<string, unknown>> = {},
): void {
  const { session_id: sessionId, tenant_id: sessionTenantId } =
    typeof session === "string" ? { session_id: session, tenant_id: app.hub.tenantOf(session) } : session;
  app.audit.record({
    action,
    principal: call.principal.subject_id,
    tenantId: call.principal.tenant_id,
    sessionId,
    sessionTenantId,
    sourceIp: call.clientAddress ?? UNKNOWN_CLIENT,
    detail,
  });
}
