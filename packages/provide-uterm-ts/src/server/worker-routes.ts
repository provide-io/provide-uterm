//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The routes about a worker itself, whoever made it: `/worker/{worker_id}/...`. */

import { malformedId, refusal, type ServerFeature } from "./feature.ts";
import { disconnectWorker } from "./worker-presence.ts";

export const WORKERS: ServerFeature = {
  routes: [
    {
      method: "POST",
      template: "/worker/{worker_id}/disconnect_worker",
      async handle(app, { params, principal }) {
        const workerId = params.worker_id as string;
        const malformed = malformedId(workerId);
        if (malformed !== undefined) {
          return malformed;
        }
        const denied = (status: number, reason: string, detail: string): Response => {
          app.hub.report("auth.denied", workerId, {
            principal: principal.subject_id,
            metadata: { status, reason },
          });
          return refusal(status, detail);
        };
        const { authorization } = app.hub;
        if (!(await authorization.isAdmin(principal))) {
          return denied(403, "admin_required", "admin role required");
        }
        // The hub knows workers that no session describes, and tells an admin of
        // the whole server which it does not.
        if (principal.tenant_id !== null) {
          const session = app.registry.definition(workerId);
          if (session === undefined || !(await authorization.canKnowOf(principal, session))) {
            return denied(404, "unknown_session", `unknown session: ${workerId}`);
          }
          if (!(await authorization.belongs(principal, session))) {
            return denied(403, "admin_required", "admin role required");
          }
        }
        return (await disconnectWorker(app.hub, workerId))
          ? Response.json({ ok: true, worker_id: workerId })
          : Response.json({ error: "No worker connected." }, { status: 404 });
      },
    },
  ],
};
