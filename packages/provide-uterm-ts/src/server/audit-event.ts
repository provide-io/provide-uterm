//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The record of who did what. */

import type { AppServices, RouteCall } from "./feature.ts";
import { UNKNOWN_CLIENT } from "./hijack-routes.ts";

/** Write down that the caller did `action` to `sessionId`. Port of `audit_event`. */
export function auditEvent(
  app: AppServices,
  call: Pick<RouteCall, "principal" | "clientAddress">,
  action: string,
  sessionId: string,
  detail: Readonly<Record<string, unknown>> = {},
): void {
  app.audit.record({
    action,
    principal: call.principal.subject_id,
    sessionId,
    sourceIp: call.clientAddress ?? UNKNOWN_CLIENT,
    detail,
  });
}
