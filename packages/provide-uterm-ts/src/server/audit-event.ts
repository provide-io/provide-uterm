//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The record of who did what. */

import { getLogger } from "../telemetry/index.ts";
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
  const logger = app.logger ?? getLogger("provide.uterm.server.audit");
  logger.info(
    {
      action,
      principal: call.principal.subject_id,
      session_id: sessionId,
      source_ip: call.clientAddress ?? UNKNOWN_CLIENT,
      detail,
    },
    "audit_event",
  );
}
