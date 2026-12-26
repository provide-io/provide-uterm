//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the server keeps across a restart: it says so, and clears away what is out of date. */

import { databasePath } from "../controlplane/index.ts";
import { getLogger } from "../telemetry/index.ts";
import { every } from "./background.ts";
import { type AppServices, type ServerFeature, settingsOf } from "./feature.ts";
import { gatewayLoginsOf } from "./gateways.ts";

/** What programs are given by those that run more than one copy of them. */
const REPLICATING: Readonly<Record<string, string>> = {
  KUBERNETES_SERVICE_HOST: "Kubernetes",
  K_SERVICE: "Cloud Run",
  WEBSITE_INSTANCE_ID: "Azure App Service",
  ECS_CONTAINER_METADATA_URI: "AWS ECS",
  ECS_CONTAINER_METADATA_URI_V4: "AWS ECS",
  FLY_APP_NAME: "Fly.io",
};

/** Who may run several copies of this server, as far as its environment tells. */
export function replicators(environment: Readonly<Record<string, string | undefined>>): string[] {
  const found = Object.entries(REPLICATING).flatMap(([name, who]) => (environment[name] ? [who] : []));
  return [...new Set(found)].sort();
}

/** What is there after a restart, and what is not. Port of `_build_durability_capabilities`. */
function durability(app: AppServices): Record<string, unknown> {
  const { backend } = app.controlPlane;
  const isStored = backend === "sqlite";
  // Without a gateway there are no registered SSH keys, kept or not.
  const sshKeys = gatewayLoginsOf(app) === undefined ? [] : ["ssh_keys"];
  return {
    control_plane_backend: backend,
    durable_state: isStored ? ["resume_tokens", ...sshKeys] : [],
    process_local_state: [
      "tunnel_tokens",
      "webhook_registrations",
      "fanout_groups",
      "approvals",
      "leases",
      "live_session_arbitration",
      "session_registry_runtime_state",
      ...(isStored ? [] : sshKeys),
    ],
    ha_safe: false,
    notes: [
      `SQLite mode persists only the resume-token store${sshKeys.length > 0 ? " and the registered SSH keys" : ""}.`,
      "Session records, approvals, and hijack leases are in-memory and are lost on restart.",
      "Tunnel tokens, webhook registrations, and fan-out groups remain process-local.",
      "Run one active instance of this server.",
    ],
  };
}

/** Say in the log what a restart costs. */
function announce(app: AppServices): void {
  const logger = app.logger ?? getLogger("provide.uterm.server");
  if (app.controlPlane.backend === "sqlite") {
    // Never the URL, which may hold a password: this is the file, or is refused.
    const file = databasePath(settingsOf<{ database_url: string }>(app, "control_plane").database_url);
    logger.info({ backend: "sqlite", file }, "server_durability");
    return;
  }
  logger.warn({ backend: "memory", reason: "nothing of its state is there after a restart" }, "server_durability");
  const where = replicators(process.env);
  if (where.length > 0) {
    // A link of one copy means nothing to another. People find out in production.
    logger.error(
      { where, reason: "its state is not shared between copies: run one alone" },
      "server_may_be_replicated",
    );
  }
}

const reaping = (app: AppServices) =>
  settingsOf<{ reap_interval_s: number; reap_retention_s: number }>(app, "control_plane");

/** The state of the server, and where it is. */
export const CONTROL_PLANE: ServerFeature = {
  routes: [
    {
      method: "GET",
      template: "/api/durability/capabilities",
      handle: async (app) => Response.json(durability(app)),
    },
  ],
  services: [
    (app) => {
      announce(app);
      const { reap_interval_s: intervalS, reap_retention_s: retentionS } = reaping(app);
      return every("control_plane_reap", intervalS, async ({ controlPlane, clock }) => {
        await controlPlane.reap({ now: clock(), retentionS });
      })(app);
    },
  ],
};
