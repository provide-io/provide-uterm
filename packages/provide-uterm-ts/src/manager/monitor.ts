//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Looks after a fleet: who has ended, who has gone quiet, and how many are missing.
 *
 * Port of `provide.uterm.manager._monitor`.
 */

import { existsSync, readdirSync, rmSync, statSync } from "node:fs";
import { join } from "node:path";
import { ACTIVE_STATES, type AgentStatus, RUNNING_STATES } from "./agent.ts";
import type { Fleet } from "./fleet.ts";
import type { Launcher } from "./launcher.ts";

/** How long an agent is queued before it is started without having been asked for, in seconds. */
const QUEUED_LAUNCH_DELAY_S = 30;

/** How long what a worker printed is kept, in seconds. */
export const WORKER_LOG_RETENTION_S = 3 * 86_400;

/** Rounds from one look at old logs to the next: about an hour. */
export const ROUNDS_PER_CLEANUP = 360;

/** Note how the process of an agent ended. */
export function noteExit(agent: AgentStatus, code: number, now: number): void {
  if (code !== 0) {
    agent.state = "error";
    agent.exit_reason ||= `exit_code_${code}`;
    agent.error_message ||= `Process exited with code ${code}`;
    agent.stopped_at = now;
  } else if (agent.state === "error" || agent.error_message) {
    agent.state = "error";
    agent.exit_reason ||= "reported_error_then_exit_0";
  } else {
    agent.state = "completed";
    agent.exit_reason ||= "target_reached";
    agent.completed_at = now;
    agent.stopped_at = now;
  }
}

/** What looks after one fleet. */
export class Monitor {
  readonly #fleet: Fleet;
  readonly #launcher: Launcher;
  /** Since when each agent is queued. */
  readonly #queuedSince = new Map<string, number>();
  #rounds = 0;

  constructor(launcher: Launcher) {
    this.#launcher = launcher;
    this.#fleet = launcher.fleet;
  }

  /** Look at everything once. */
  async round(): Promise<void> {
    this.#noteExits();
    await this.#endQuiet();
    this.#startForgotten();
    await this.#endBust();
    await this.#keepSize();
    this.#rounds += 1;
    if (this.#rounds % ROUNDS_PER_CLEANUP === 0) {
      this.#deleteOldLogs();
    }
  }

  #noteExits(): void {
    const { agents, logger, processes } = this.#fleet;
    for (const [id, { exitCode, isStopping }] of processes) {
      if (exitCode === undefined || isStopping) {
        continue;
      }
      logger.warn({ agent_id: id, exit_code: exitCode }, "terminal.agent.exited");
      processes.delete(id);
      const agent = agents.get(id);
      if (agent !== undefined) {
        noteExit(agent, exitCode, this.#fleet.now());
        this.#launcher.release(id);
      }
      this.#fleet.announce();
    }
  }

  /** End `agents` for good, each with what `fields` say of it. */
  async #end(agents: readonly AgentStatus[], fields: Partial<AgentStatus>): Promise<void> {
    const processes = agents.map(({ agent_id: id }) => ({ id, process: this.#fleet.processes.get(id) }));
    for (const agent of agents) {
      Object.assign(agent, fields, { stopped_at: this.#fleet.now() });
    }
    await Promise.all(processes.map(({ id, process }) => this.#launcher.end(id, process)));
    for (const { id } of processes) {
      this.#launcher.release(id);
    }
    if (agents.length > 0) {
      this.#fleet.announce();
    }
  }

  async #endQuiet(): Promise<void> {
    const { agents, config, logger } = this.#fleet;
    const now = this.#fleet.now();
    const patience = config.heartbeat_timeout_s;
    const quiet = [...agents.values()].filter(
      ({ state, last_update_time: last }) => RUNNING_STATES.has(state) && now - last > patience,
    );
    for (const { agent_id: id } of quiet) {
      logger.warn({ agent_id: id, timeout_s: patience }, "agent_heartbeat_timeout");
    }
    await this.#end(quiet, {
      state: "error",
      error_message: `No heartbeat in ${patience.toFixed(0)}s - agent process may have crashed or is stuck`,
      error_type: "HeartbeatTimeout",
      error_timestamp: now,
      exit_reason: "heartbeat_timeout",
    });
  }

  /** Start the agents that have been queued for a while, unless their number is looked after anyway. */
  #startForgotten(): void {
    const { agents, desiredAgents, logger, options } = this.#fleet;
    const now = this.#fleet.now();
    const patience = options.queuedLaunchDelayS ?? QUEUED_LAUNCH_DELAY_S;
    const waiting = [...agents.values()].filter(
      ({ state, pid, started_at: startedAt }) => state === "queued" && pid === 0 && startedAt === null,
    );
    const ids = new Set(waiting.map(({ agent_id: id }) => id));
    for (const id of this.#queuedSince.keys()) {
      if (!ids.has(id)) {
        this.#queuedSince.delete(id);
      }
    }
    for (const agent of waiting) {
      const { agent_id: id, config } = agent;
      const since = this.#queuedSince.get(id) ?? now;
      this.#queuedSince.set(id, since);
      if (now - since < patience) {
        continue;
      }
      this.#queuedSince.delete(id);
      if (desiredAgents > 0) {
        continue;
      }
      if (config) {
        logger.warn({ agent_id: id, queued_s: Math.round(now - since) }, "stale_queued_agent_launching");
        this.#launcher.startQueued(id, config);
      } else {
        agent.state = "stopped";
        agent.exit_reason = "no_config";
      }
    }
  }

  async #endBust(): Promise<void> {
    const { agents, bustRespawn, logger, paused } = this.#fleet;
    if (!bustRespawn || paused) {
      return;
    }
    const bust = [...agents.values()].filter(
      ({ state, activity_context: context }) => state === "running" && String(context).toUpperCase() === "BUST",
    );
    for (const { agent_id: id } of bust) {
      logger.info({ agent_id: id }, "bust_respawn_killing_agent");
    }
    await this.#end(bust, { state: "stopped", exit_reason: "bust_respawn" });
  }

  /** Bring the fleet to the size it is to have, and replace the agents that have finished. */
  async #keepSize(): Promise<void> {
    const { agents, desiredAgents, paused } = this.#fleet;
    if (desiredAgents <= 0 || paused) {
      return;
    }
    const finished = this.#launcher.finished();
    const lingering = finished.map(({ agent_id: id }) => ({ id, process: this.#fleet.processes.get(id) }));
    for (const { id } of lingering) {
      this.#launcher.forget(id);
    }
    const active = [...agents.values()].filter(
      ({ agent_id: id, state }) => ACTIVE_STATES.has(state) || this.#launcher.isComing(id),
    );
    if (active.length < desiredAgents) {
      const config = [...active, ...finished].find((agent) => agent.config)?.config ?? this.#launcher.lastConfig;
      if (config) {
        this.#launcher.startMore(desiredAgents - active.length, config);
      }
    } else {
      await this.#endExcess(active, active.length - desiredAgents);
    }
    await Promise.all(lingering.map(({ id, process }) => this.#launcher.end(id, process)));
  }

  /** End the last `excess` of the agents, and forget them. */
  async #endExcess(active: readonly AgentStatus[], excess: number): Promise<void> {
    const ids = active.map(({ agent_id: id }) => id).sort();
    const last = ids.slice(ids.length - excess);
    for (const id of last) {
      this.#fleet.logger.info({ agent_id: id, excess }, "desired_state_killing");
    }
    await Promise.all(last.map((id) => this.#launcher.kill(id)));
    for (const id of last) {
      this.#fleet.agents.delete(id);
    }
  }

  /** Delete what was put aside, or is of agents nobody knows any more, once it is old. */
  #deleteOldLogs(): void {
    const { agents, config, logger } = this.#fleet;
    const cutoff = (this.#fleet.now() - WORKER_LOG_RETENTION_S) * 1000;
    const isUnneeded = (name: string) =>
      name.endsWith(".log.prev") || (name.endsWith(".log") && !agents.has(name.slice(0, -".log".length)));
    let deleted = 0;
    // Before the first worker is started there is no such directory.
    for (const name of existsSync(config.log_dir) ? readdirSync(config.log_dir).filter(isUnneeded) : []) {
      const path = join(config.log_dir, name);
      const found = statSync(path, { throwIfNoEntry: false });
      if (found?.isFile() && found.mtimeMs < cutoff) {
        rmSync(path, { force: true });
        deleted += 1;
      }
    }
    if (deleted > 0) {
      logger.info({ deleted }, "worker_log_cleanup");
    }
  }
}
