//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A manager of agents: the fleet, what starts and stops it, and what looks after it.
 *
 * Port of `provide.uterm.manager.core.AgentManager`.
 */

import { diagnosticCode } from "../telemetry/error-code.ts";
import { getLogger } from "../telemetry/index.ts";
import type { ManagerConfig } from "./config.ts";
import { Fleet } from "./fleet.ts";
import { Launcher, type LauncherTiming } from "./launcher.ts";
import { Monitor } from "./monitor.ts";
import type { ManagerOptions } from "./plugins.ts";
import { CONFIG_DIR_ENV, checkedConfigPath } from "./sandbox.ts";
import { webhookPolicy } from "./spawn-policy.ts";

/** The shortest pause between two rounds, in seconds, whatever is configured. */
const SHORTEST_PAUSE_S = 0.1;

/** The options with those filled in that a manager cannot do without. */
function settled(config: ManagerConfig, options: ManagerOptions) {
  const { logger = getLogger("provide.uterm.manager"), now = () => Date.now() / 1000, outbound } = options;
  const { spawn_policy_webhook_url: url } = config;
  const webhook = {
    egressProxyUrl: config.egress_proxy_url ?? undefined,
    ...outbound,
    url,
    secret: config.spawn_policy_webhook_secret,
    timeoutS: config.spawn_policy_webhook_timeout_s,
    now,
    logger,
  };
  return { ...options, logger, now, policy: url === "" ? options.policy : webhookPolicy(webhook) };
}

/** One manager. */
export class AgentManager {
  readonly config: ManagerConfig;
  readonly fleet: Fleet;
  readonly launcher: Launcher;
  /** Resolves when nobody needs the manager any more, if it is to stop then. */
  readonly idle: Promise<void>;
  readonly #monitor: Monitor;
  /** The MCP clients that are connected. */
  readonly #clients = new Set<object>();
  #goodbye: NodeJS.Timeout | undefined;
  #end!: () => void;

  constructor(config: ManagerConfig, options: ManagerOptions = {}, timing: Partial<LauncherTiming> = {}) {
    this.config = config;
    this.fleet = new Fleet(config, settled(config, options));
    this.launcher = new Launcher(this.fleet, timing);
    this.#monitor = new Monitor(this.launcher);
    this.idle = new Promise((resolve) => {
      this.#end = resolve;
    });
  }

  /**
   * Where a configuration really is, which is what an agent is to be started from.
   *
   * @throws {ConfigPathRejectedError} When it is not in the directory it has to be in.
   */
  checkedConfigPath(path: string): string {
    return checkedConfigPath(path, this.config.spawn_config_dir.trim() || this.fleet.variable(CONFIG_DIR_ENV));
  }

  /** Look at the whole fleet once. */
  round(): Promise<void> {
    return this.#monitor.round();
  }

  /**
   * Look after the fleet from now on.
   *
   * @returns What ends that, every agent with it, and writes the fleet down.
   */
  start(): () => Promise<void> {
    const { config, fleet } = this;
    fleet.sample("startup");
    const ends = [
      this.#repeat("monitor", () => this.round(), config.health_check_interval_s, 0),
      this.#repeat("samples", () => fleet.sample("interval"), fleet.samples.intervalS),
      this.#repeat("state", () => fleet.save(), config.save_interval_s),
    ];
    return async () => {
      clearTimeout(this.#goodbye);
      await Promise.all(ends.map((end) => end()));
      await this.launcher.close();
      fleet.save();
    };
  }

  /** Do `work` again and again, each time `seconds` after it was done. */
  #repeat(name: string, work: () => Promise<void> | void, seconds: number, firstS = seconds): () => Promise<void> {
    const pauseMs = Math.max(seconds, SHORTEST_PAUSE_S) * 1000;
    let running: Promise<void> | undefined;
    let isOver = false;
    let timer: NodeJS.Timeout;
    const once = async () => {
      try {
        await work();
      } catch (error) {
        this.fleet.logger.error({ error: diagnosticCode(error), background_task: name }, "manager_background_failed");
      }
      if (!isOver) {
        next(pauseMs);
      }
    };
    const next = (waitMs: number) => {
      timer = setTimeout(() => {
        running = once();
      }, waitMs);
    };
    next(firstS * 1000);
    return async () => {
      isOver = true;
      clearTimeout(timer);
      await running;
    };
  }

  /**
   * Note that an MCP client is connected.
   *
   * @returns What to call once it is no longer. After the last one the manager may stop.
   */
  welcome(): () => void {
    const client = {};
    this.#clients.add(client);
    clearTimeout(this.#goodbye);
    this.fleet.logger.info({ total: this.#clients.size }, "mcp_client_registered");
    return () => {
      this.#clients.delete(client);
      this.fleet.logger.info({ remaining: this.#clients.size }, "mcp_client_unregistered");
      if (this.#isUnneeded) {
        const grace = this.config.auto_shutdown_grace_s;
        this.fleet.logger.info({ grace_s: grace }, "auto_shutdown_scheduled");
        clearTimeout(this.#goodbye);
        this.#goodbye = setTimeout(() => this.#stopIfUnneeded(), grace * 1000);
      }
    };
  }

  get #isUnneeded(): boolean {
    return this.config.auto_shutdown_enabled && this.#clients.size === 0 && !this.fleet.isActive;
  }

  #stopIfUnneeded(): void {
    if (this.#isUnneeded) {
      this.fleet.logger.info({}, "auto_shutdown_executing");
      this.#end();
    }
  }
}
