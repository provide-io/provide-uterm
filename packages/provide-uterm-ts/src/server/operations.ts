//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the server counts, and says about its own settings, to those it knows. */

import { computeSecurityPosture, type PostureConfig } from "../serverconfig/index.ts";
import type { AppServices, ServerFeature } from "./feature.ts";

/** The counters that exist from the start, so that whoever scrapes them before the first event finds them at zero. */
export const INITIAL_METRICS: readonly string[] = [
  "http_requests_total",
  "http_requests_4xx_total",
  "http_requests_5xx_total",
  "http_requests_error_total",
  "auth_failures_http_total",
  "auth_failures_ws_total",
  "ws_disconnect_total",
  "ws_disconnect_worker_total",
  "ws_disconnect_browser_total",
  "hijack_conflicts_total",
  "hijack_lease_expiries_total",
  "hijack_acquires_total",
  "hijack_releases_total",
  "hijack_steps_total",
  "ws_browser_rate_limited_total",
  "ws_browser_control_rate_limited_total",
  "ws_worker_frame_invalid_total",
  "rest_acquire_rate_limited_total",
  "rest_send_rate_limited_total",
  "rest_step_rate_limited_total",
  "webhook_delivery_blocked_total",
  "webhook_delivery_blocked_tunnel_total",
  "webhook_auto_unregistered_total",
  "webhook_delivery_failed_total",
  "webhook_delivery_giving_up_total",
  "event_bus_subscriber_drop_total",
];

/** The text format of Prometheus, sorted by name. */
export function prometheusText(metrics: ReadonlyMap<string, number>): string {
  return [...metrics.keys()]
    .sort()
    .map((name) => `# TYPE ${name} counter\n${name} ${metrics.get(name)}\n`)
    .join("");
}

const countersOf = ({ metrics }: AppServices): ReadonlyMap<string, number> => metrics ?? new Map();

export const OPERATIONS: ServerFeature = {
  routes: [
    {
      method: "GET",
      template: "/api/metrics",
      handle: async (app) => Response.json({ metrics: Object.fromEntries(countersOf(app)) }),
    },
    {
      method: "GET",
      template: "/api/metrics/prometheus",
      handle: async (app) =>
        new Response(prometheusText(countersOf(app)), {
          headers: { "Content-Type": "text/plain; version=0.0.4; charset=utf-8" },
        }),
    },
    {
      method: "GET",
      template: "/api/security-posture",
      async handle({ config, hub, ...app }, { principal }) {
        const posture = app.posture ?? computeSecurityPosture(config as unknown as PostureConfig);
        // What is relaxed is a map for whoever wants to break in.
        const isTrusted = principal.roles.has("operator") || (await hub.authorization.isAdmin(principal));
        return Response.json(isTrusted ? posture : { environment: posture.environment, secure: posture.secure });
      },
    },
  ],
};
