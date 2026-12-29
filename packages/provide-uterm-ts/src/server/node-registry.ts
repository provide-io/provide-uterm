//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Tells the operator's registry of servers that this one is alive.
 *
 * Port of `node_registry_heartbeat` of the reference. It says how many browsers
 * and workers there are, never which.
 */

import { diagnosticCode } from "../telemetry/error-code.ts";
import { every } from "./background.ts";
import type { AppServices, ServerFeature } from "./feature.ts";
import { askWebhook, governanceWebhook, type WebhookEndpoint } from "./webhook-question.ts";

/** How long the registry may take to answer. */
const TIMEOUT_S = 5;
/** The shortest pause between two announcements, whatever is configured. */
const MIN_INTERVAL_S = 0.01;

async function announce(
  { hub, config }: AppServices,
  { secret, ...registry }: WebhookEndpoint,
  signal: AbortSignal,
): Promise<void> {
  const workers = hub.registry.all();
  const status = {
    node_id: (config.server as { node_id: string }).node_id,
    active_sessions: workers.reduce((total, { browsers }) => total + browsers.size, 0),
    worker_count: workers.length,
    timestamp: hub.wallNow(),
  };
  // The secret is shown and signs nothing: whoever holds the registry holds it too.
  const headers: Record<string, string> = secret ? { Authorization: `Bearer ${secret}` } : {};
  try {
    await askWebhook({ ...registry, signal }, status, { headers, statusOnly: true });
  } catch (error) {
    if (!signal.aborted) {
      hub.logger.warn({ error: diagnosticCode(error) }, "node_registry_heartbeat_failed");
    }
  }
}

export const NODE_REGISTRY: ServerFeature = {
  services: [
    (app) => {
      const { discovery_provider: provider, registry_webhook_interval_s: seconds } = app.config.governance as {
        discovery_provider: string;
        registry_webhook_interval_s: number;
      };
      const registry = governanceWebhook(app, "registry_webhook", TIMEOUT_S);
      // There is one provider, and any other name means none.
      if (registry === undefined || provider !== "webhook") {
        return async () => {};
      }
      const run = (_app: AppServices, signal: AbortSignal) => announce(app, registry, signal);
      return every("node_registry", Math.max(MIN_INTERVAL_S, seconds), run, { atOnce: true })(app);
    },
  ],
};
