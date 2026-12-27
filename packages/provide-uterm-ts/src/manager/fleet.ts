//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The agents there are, who is told of them, and what is written down of them.
 *
 * Port of what `provide.uterm.manager.core.AgentManager` holds. It starts and
 * stops nothing: that is what the `Launcher` does.
 */

import { readFileSync, statSync } from "node:fs";
import { keepPrivate, replacePrivateFile } from "../file-io/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";
import {
  ACTIVE_STATES,
  type AgentStatus,
  isRecord,
  newAgent,
  RUNNING_STATES,
  readFields,
  SAVED_FIELDS,
} from "./agent.ts";
import type { ManagerConfig } from "./config.ts";
import type { ManagerOptions } from "./plugins.ts";
import { SampleFile } from "./samples.ts";
import { type SampleRow, TimeseriesReader } from "./timeseries.ts";
import type { WorkerProcess } from "./worker-process.ts";

/** The largest state file that is read. */
const MAX_STATE_BYTES = 64 * 1024 * 1024;

/** The states of an agent that was at work when it was written down. Nobody runs it any more. */
const WAS_AT_WORK: ReadonlySet<string> = new Set(["running", "recovering", "disconnected", "queued"]);

/** The fleet as a whole. */
export interface SwarmStatus {
  total_agents: number;
  running: number;
  completed: number;
  errors: number;
  stopped: number;
  uptime_seconds: number;
  timeseries_file: string;
  timeseries_interval_seconds: number;
  timeseries_samples: number;
  swarm_paused: boolean;
  bust_respawn: boolean;
  desired_agents: number;
  agents: AgentStatus[];
}

/** Somebody who is told the status of the fleet whenever it changes. */
export type StatusListener = (status: string) => Promise<void>;

/** The options of a fleet, which always has a clock and a log. */
export interface FleetOptions extends ManagerOptions {
  logger: Logger;
  now: () => number;
}

/** The fleet. */
export class Fleet {
  readonly config: ManagerConfig;
  readonly options: FleetOptions;
  readonly logger: Logger;
  readonly agents = new Map<string, AgentStatus>();
  readonly processes = new Map<string, WorkerProcess>();
  /** How many agents there are to be. Zero leaves their number alone. */
  desiredAgents = 0;
  paused = false;
  /** Whether an agent that says it is bust is replaced. */
  bustRespawn = false;
  readonly samples: TimeseriesReader;
  readonly #file: SampleFile;
  readonly #listeners = new Set<StatusListener>();
  readonly #startTime: number;

  constructor(config: ManagerConfig, options: FleetOptions) {
    this.config = config;
    this.options = options;
    this.logger = options.logger;
    this.#startTime = this.now();
    this.#file = new SampleFile(config.timeseries_dir, this.#startTime, this.logger);
    this.samples = new TimeseriesReader(this.#file, {
      path: this.#file.path,
      intervalS: config.timeseries_interval_s,
    });
  }

  /** Wall-clock seconds. */
  now(): number {
    return this.options.now();
  }

  /** What `name` is set to in the environment, without the spaces around it. */
  variable(name: string): string {
    return ((this.options.env ?? process.env)[name] ?? "").trim();
  }

  /** Whether an agent more would be one too many. */
  get isFull(): boolean {
    return this.agents.size >= this.config.max_agents;
  }

  /** Whether an agent is at work, or about to be. */
  get isActive(): boolean {
    return [...this.agents.values()].some(({ state }) => ACTIVE_STATES.has(state));
  }

  status(): SwarmStatus {
    const agents = [...this.agents.values()];
    const count = (...states: string[]) => agents.filter(({ state }) => states.includes(state)).length;
    const { path, interval_seconds, samples } = this.samples.getInfo();
    return {
      total_agents: agents.length,
      running: count(...RUNNING_STATES),
      completed: count("completed"),
      errors: count("error", "disconnected", "blocked"),
      stopped: count("stopped"),
      uptime_seconds: this.now() - this.#startTime,
      timeseries_file: path,
      timeseries_interval_seconds: interval_seconds,
      timeseries_samples: samples,
      swarm_paused: this.paused,
      bust_respawn: this.bustRespawn,
      desired_agents: this.desiredAgents,
      agents,
    };
  }

  /** Tell `listener` of each change from now on, until what is returned is called. */
  listen(listener: StatusListener): () => void {
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  }

  /** Tell everybody who listens how things are. Who cannot be told is told no more. */
  announce(): void {
    if (this.#listeners.size === 0) {
      return;
    }
    const status = JSON.stringify(this.status());
    for (const listener of this.#listeners) {
      listener(status).catch(() => this.#listeners.delete(listener));
    }
  }

  /** Pause the swarm, and every agent at work. */
  pause(): Record<string, unknown> {
    this.paused = true;
    for (const agent of this.agents.values()) {
      agent.paused ||= RUNNING_STATES.has(agent.state);
    }
    this.announce();
    return { paused: true, affected: [...this.agents.values()].filter(({ paused }) => paused).length };
  }

  /** Have the swarm go on, and every agent of it. */
  resume(): Record<string, unknown> {
    this.paused = false;
    const paused = [...this.agents.values()].filter((agent) => agent.paused);
    for (const agent of paused) {
      agent.paused = false;
    }
    this.announce();
    return { paused: false, resumed: paused.length };
  }

  /** Write a sample of how things are. */
  sample(reason: string): void {
    const status = this.status();
    this.#file.write(this.options.timeseries?.row(status, reason) ?? this.#row(status, reason));
    this.samples.samplesCount += 1;
  }

  #row(status: SwarmStatus, reason: string): SampleRow {
    const { total_agents, running, completed, errors, stopped, uptime_seconds } = status;
    return { ts: this.now(), reason, total_agents, running, completed, errors, stopped, uptime_seconds };
  }

  /** What the samples of the last `windowMinutes` come to, which only a plugin can tell. */
  summary(windowMinutes: number): Record<string, unknown> {
    return (
      this.options.timeseries?.summary(this.samples, windowMinutes) ?? {
        window_minutes: windowMinutes,
        rows: 0,
        error: "no timeseries plugin configured",
      }
    );
  }

  /** Write the fleet down for the next start, if there is a place for it. */
  save(): void {
    const { state_file: path } = this.config;
    if (path === "") {
      return;
    }
    const state = {
      timestamp: this.now(),
      desired_agents: this.desiredAgents,
      swarm_paused: this.paused,
      bust_respawn: this.bustRespawn,
      agents: Object.fromEntries(this.agents),
    };
    try {
      replacePrivateFile(path, JSON.stringify(state, null, 2));
    } catch (error) {
      this.logger.error({ error: diagnosticCode(error), state_file: path }, "state_save_failed");
    }
  }

  /** Take up the fleet that was written down. What cannot be read of it is left out. */
  restore(): void {
    const { state_file: path } = this.config;
    if (path === "") {
      return;
    }
    const size = statSync(path, { throwIfNoEntry: false })?.size;
    if (size === undefined) {
      return;
    }
    try {
      keepPrivate(path);
      if (size > MAX_STATE_BYTES) {
        throw new Error("the state file is too large");
      }
      this.#take(JSON.parse(readFileSync(path, "utf8")) as Record<string, unknown>);
    } catch (error) {
      this.logger.error({ error: diagnosticCode(error) }, "state_load_failed");
      return;
    }
    this.logger.info(
      { count: this.agents.size, desired_agents: this.desiredAgents, swarm_paused: this.paused, state_file: path },
      "agents_loaded_from_state",
    );
  }

  #take({ desired_agents: desired, swarm_paused: paused, bust_respawn: bust, agents }: Record<string, unknown>): void {
    const count = Math.trunc(Number(desired ?? 0)) || 0;
    this.desiredAgents = Math.min(Math.max(count, 0), this.config.max_agents);
    this.paused = paused === true;
    this.bustRespawn = bust === true;
    for (const [id, saved] of Object.entries(isRecord(agents) ? agents : {})) {
      const read = isRecord(saved) ? readFields(saved, SAVED_FIELDS) : { problems: "no object" };
      if ("problems" in read) {
        this.logger.warn({ agent_id: id, problems: read.problems }, "agent_state_load_skipped");
        continue;
      }
      const agent = newAgent(id, { state: "stopped", ...read.data, agent_id: id });
      agent.state = WAS_AT_WORK.has(agent.state) ? "stopped" : agent.state;
      this.agents.set(id, agent);
    }
  }
}
