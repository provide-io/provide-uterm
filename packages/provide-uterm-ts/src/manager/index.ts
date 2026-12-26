//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The External Management Tier: a manager of agents, and its boundary. */

export type { AgentStatus } from "./agent.ts";
export * from "./app.ts";
export * from "./auth.ts";
export { MANAGER_CONFIG_DEFAULTS, MAX_AGENTS_LIMIT, type ManagerConfig, managerConfig } from "./config.ts";
export type { SwarmStatus } from "./fleet.ts";
export { AgentManager } from "./manager.ts";
export type * from "./plugins.ts";
export { CONFIG_DIR_ENV, ConfigPathRejectedError } from "./sandbox.ts";
export type { SpawnPolicy, SpawnQuestion } from "./spawn-policy.ts";
export * from "./supervision.ts";
export * from "./timeseries.ts";
export * from "./tools.ts";
