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
        if (!(await app.hub.authorization.isAdmin(principal))) {
          app.hub.report("auth.denied", workerId, {
            principal: principal.subject_id,
            metadata: { status: 403, reason: "admin_required" },
          });
          return refusal(403, "admin role required");
        }
        return (await disconnectWorker(app.hub, workerId))
          ? Response.json({ ok: true, worker_id: workerId })
          : Response.json({ error: "No worker connected." }, { status: 404 });
      },
    },
  ],
};
