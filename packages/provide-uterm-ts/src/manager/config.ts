//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How a manager is set up.
 *
 * Port of `ManagerConfig` of the Python module `provide.uterm.manager.config`:
 * the names and the defaults are the reference's.
 */

import { MANAGER_CORS_ORIGIN, MANAGER_PORT, SERVER_HOST } from "../defaults/index.ts";
import { egressProxyUrlComplaint } from "../egress/index.ts";

/** Most agents a manager may be told to look after. */
export const MAX_AGENTS_LIMIT = 10_000;

/** Everything that can be set. */
export interface ManagerConfig {
  host: string;
  /** Zero has the system pick a free one. */
  port: number;
  /** Most agents there may be at once. */
  max_agents: number;
  /** Where the fleet is written down for the next start. Nowhere when empty. */
  state_file: string;
  /** Where the samples go. `logs/metrics` when empty. */
  timeseries_dir: string;
  /** Where what the workers print goes. `logs/workers` when empty. */
  log_dir: string;
  health_check_interval_s: number;
  /** How long an agent may say nothing before it counts as dead. */
  heartbeat_timeout_s: number;
  save_interval_s: number;
  timeseries_interval_s: number;
  /** The variable that holds the operator's token. */
  auth_token_env_var: string;
  /** The variable that holds the workers' secret. */
  auth_worker_token_env_var: string;
  /** Take no worker's report under the secret itself, only under the token made of it for that agent. */
  enforce_per_agent_worker_token: boolean;
  /** The pages of other origins that may call the manager. */
  cors_origins: readonly string[];
  /** What the name of a variable begins with that workers get to see. */
  worker_env_prefix: string;
  /** Limits of a worker process. Zero sets none. */
  worker_rlimit_nofile_soft: number;
  worker_rlimit_nofile_hard: number;
  worker_rlimit_as_mb: number;
  worker_rlimit_cpu_s: number;
  /** The directory the configurations of agents have to be in. */
  spawn_config_dir: string;
  /** Who is asked before an agent is started. */
  spawn_policy_webhook_url: string;
  spawn_policy_webhook_secret: string;
  spawn_policy_webhook_timeout_s: number;
  /** The proxy that webhook is reached through. It may hold credentials. */
  egress_proxy_url: string | null;
  /** Stop once the last MCP client has gone and no agent is at work. */
  auto_shutdown_enabled: boolean;
  auto_shutdown_grace_s: number;
  /** What is answered without a token. */
  auth_public_paths: readonly string[];
  auth_public_prefixes: readonly string[];
}

export const MANAGER_CONFIG_DEFAULTS: Readonly<ManagerConfig> = {
  host: SERVER_HOST,
  port: MANAGER_PORT,
  max_agents: 200,
  state_file: "",
  timeseries_dir: "logs/metrics",
  log_dir: "logs/workers",
  health_check_interval_s: 10,
  heartbeat_timeout_s: 60,
  save_interval_s: 60,
  timeseries_interval_s: 20,
  auth_token_env_var: "UTERM_MANAGER_API_TOKEN",
  auth_worker_token_env_var: "UTERM_MANAGER_WORKER_TOKEN",
  enforce_per_agent_worker_token: false,
  cors_origins: [MANAGER_CORS_ORIGIN],
  worker_env_prefix: "UTERM_",
  worker_rlimit_nofile_soft: 0,
  worker_rlimit_nofile_hard: 0,
  worker_rlimit_as_mb: 0,
  worker_rlimit_cpu_s: 0,
  spawn_config_dir: "",
  spawn_policy_webhook_url: "",
  spawn_policy_webhook_secret: "",
  spawn_policy_webhook_timeout_s: 2,
  egress_proxy_url: null,
  auto_shutdown_enabled: false,
  auto_shutdown_grace_s: 30,
  auth_public_paths: ["/", "/dashboard", "/hijack", "/hijack/", "/hijack/hijack.html"],
  auth_public_prefixes: ["/static/", "/hijack/assets/"],
};

/** What is as usual when it is nothing. */
const NEVER_NOTHING: ReadonlySet<string> = new Set(["timeseries_dir", "log_dir", "save_interval_s"]);

/** The longest an interval or a wait may be, in seconds. A timer of Node's that is set for longer goes off at once. */
export const MAX_WAIT_S = 24 * 86_400;

/** Whether a number is a count of something. */
function isCount(value: number): boolean {
  return Number.isSafeInteger(value) && value >= 0;
}

/** Whether a number is a time to wait. */
function isDuration(value: number): boolean {
  return value >= 0 && value <= MAX_WAIT_S;
}

const VARIABLE_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

/** What each setting has to be, and how to say so. */
const RULES: Partial<{ [K in keyof ManagerConfig]: readonly [(value: ManagerConfig[K]) => boolean, string] }> = {
  host: [(host) => /^[^\s\p{Cc}]+$/u.test(host), "must be a host name or an address"],
  port: [(port) => isCount(port) && port <= 65_535, "must be a number from 0 to 65535"],
  max_agents: [(most) => isCount(most) && most <= MAX_AGENTS_LIMIT, `must be a number from 0 to ${MAX_AGENTS_LIMIT}`],
  health_check_interval_s: [isDuration, "must be a number of seconds, at most 24 days"],
  heartbeat_timeout_s: [isDuration, "must be a number of seconds, at most 24 days"],
  save_interval_s: [isDuration, "must be a number of seconds, at most 24 days"],
  timeseries_interval_s: [isDuration, "must be a number of seconds, at most 24 days"],
  auto_shutdown_grace_s: [isDuration, "must be a number of seconds, at most 24 days"],
  spawn_policy_webhook_timeout_s: [isDuration, "must be a number of seconds, at most 24 days"],
  worker_rlimit_nofile_soft: [isCount, "must be a whole number that is not negative"],
  worker_rlimit_nofile_hard: [isCount, "must be a whole number that is not negative"],
  worker_rlimit_as_mb: [isCount, "must be a whole number that is not negative"],
  worker_rlimit_cpu_s: [isCount, "must be a whole number that is not negative"],
  auth_token_env_var: [(name) => VARIABLE_NAME.test(name), "must be the name of a variable"],
  auth_worker_token_env_var: [(name) => VARIABLE_NAME.test(name), "must be the name of a variable"],
  // An empty one begins every name, and would hand workers all the manager has.
  worker_env_prefix: [(prefix) => VARIABLE_NAME.test(prefix), "must be the beginning of the name of a variable"],
};

/** Whether `value` is of the type its default is. */
function isTyped(name: keyof ManagerConfig, value: unknown): boolean {
  const usual = MANAGER_CONFIG_DEFAULTS[name];
  if (usual === null) {
    return value === null || typeof value === "string";
  }
  return Array.isArray(usual)
    ? Array.isArray(value) && value.every((item) => typeof item === "string")
    : typeof value === typeof usual;
}

/**
 * The defaults with what is `given` over them.
 *
 * @throws {Error} When something of it cannot be. It names the setting and not its value, which may be a secret.
 */
export function managerConfig(given: Partial<ManagerConfig> = {}): ManagerConfig {
  const config = { ...MANAGER_CONFIG_DEFAULTS };
  for (const [name, value] of Object.entries(given) as [keyof ManagerConfig, never][]) {
    if (!Object.hasOwn(MANAGER_CONFIG_DEFAULTS, name)) {
      throw new Error(`${name} is not a setting of the manager`);
    }
    if (value === undefined) {
      continue;
    }
    if (!isTyped(name, value)) {
      throw new Error(`${name} is not of the type it has to be`);
    }
    if (NEVER_NOTHING.has(name) && (value === "" || value === 0)) {
      continue;
    }
    const [holds, complaint] = RULES[name] ?? [];
    if (holds?.(value) === false) {
      throw new Error(`${name} ${complaint}`);
    }
    config[name] = value;
  }
  const complaint = config.egress_proxy_url === null ? undefined : egressProxyUrlComplaint(config.egress_proxy_url);
  if (complaint !== undefined) {
    throw new Error(complaint.replace("security.", ""));
  }
  return config;
}
