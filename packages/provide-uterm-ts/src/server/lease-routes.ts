//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The lease routes and the mode route of a worker, in the server's table.
 *
 * What answers them is `hijack-routes.ts`, which can also be mounted without
 * a server around it.
 */

import type { FeatureRoute, ServerFeature } from "./feature.ts";
import { handleHijackRequest } from "./hijack-routes.ts";

/** One of them, answered to whoever the server knows. */
function route(method: FeatureRoute["method"], path: string): FeatureRoute {
  return {
    method,
    template: `/worker/{worker_id}/${path}`,
    async handle({ hub, registry, revocations }, { request, principal, clientAddress }) {
      // Present, because the path is one of these.
      return (await handleHijackRequest(request, {
        hub,
        registry,
        principal,
        authenticated: true,
        clientAddress,
        revocations,
      })) as Response;
    },
  };
}

export const LEASES: ServerFeature = {
  routes: [
    route("POST", "hijack/acquire"),
    route("GET", "hijack/{hijack_id}/events"),
    route("POST", "hijack/{hijack_id}/heartbeat"),
    route("GET", "hijack/{hijack_id}/snapshot"),
    route("POST", "hijack/{hijack_id}/send"),
    route("POST", "hijack/{hijack_id}/step"),
    route("POST", "hijack/{hijack_id}/release"),
    route("POST", "input_mode"),
  ],
};
