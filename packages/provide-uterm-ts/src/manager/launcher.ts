//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Starts and stops the agents of a fleet.
 *
 * Port of `AgentProcessManager` of `provide.uterm.manager.process_impl`, and of
 * the operations on the whole fleet of `provide.uterm.manager.core`.
 */

import { existsSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { type AgentStatus, newAgent, TERMINAL_STATES } from "./agent.ts";
import { dropCommand } from "./commands.ts";
import type { Fleet } from "./fleet.ts";
import { AgentNamer, agentIdAt, assertAgentId } from "./supervision.ts";
import { STOP_TIMEOUT_MS, startWorker, type WorkerProcess } from "./worker-process.ts";
import { type Naming, readWorkerConfig, workerEnvironment, workerKind } from "./worker-setup.ts";

/** Several agents that are to be started one group after the other. */
export interface Batch {
  configPaths: readonly string[];
  groupSize: number;
  /** The time from one group to the next, in seconds. */
  groupDelayS: number;
  naming: Naming;
}

/** How long is waited for what. */
export interface LauncherTiming {
  /** For a worker to end when it is asked to. */
  stopMs: number;
  /** For an agent to end that was told to restart. */
  restartMs: number;
  /** Between two looks at whether it has. */
  restartPollMs: number;
}

const TIMING: LauncherTiming = { stopMs: STOP_TIMEOUT_MS, restartMs: 60_000, restartPollMs: 500 };

/** The usual command line of a worker: what runs this process, with a module of its own. */
function nodeCommand(module: string, configPath: string, agentId: string): readonly string[] {
  return [process.execPath, module, "--config", configPath, "--agent-id", agentId];
}

/** What starts and stops the agents of one fleet. */
export class Launcher {
  readonly fleet: Fleet;
  /** What the last agent was started from. */
  lastConfig: string | undefined;
  readonly #timing: LauncherTiming;
  readonly #namer = new AgentNamer();
  /** The agents whose process is being started, and when that is over. Each has its place in the fleet. */
  readonly #starting = new Map<string, Promise<unknown>>();
  /** The agents that are waited for, to start them again, each with what tells one such wait from the next. */
  readonly #restarting = new Map<string, object>();
  readonly #launches = new Set<Promise<unknown>>();
  readonly #closing = new AbortController();
  #batch: AbortController | undefined;
  #naming: Naming = { style: "random", base: "" };

  constructor(fleet: Fleet, timing: Partial<LauncherTiming> = {}) {
    this.fleet = fleet;
    this.#timing = { ...TIMING, ...timing };
  }

  get #known() {
    const { agents, processes } = this.fleet;
    return { agents: agents.keys(), processes: processes.keys() };
  }

  /** A name no agent has or had. */
  allocateId(): string {
    return this.#namer.allocate(this.#known);
  }

  /** Have the fleet be of `count` agents from now on. */
  setDesired(count: number): void {
    this.fleet.desiredAgents = count;
    this.#namer.syncNextIndex(this.#known);
  }

  /**
   * Start an agent from a configuration that was found to be in the sandbox.
   *
   * @returns The number of its process.
   * @throws {Error} When it cannot be started. The text is for the log.
   */
  async start(configPath: string, agentId: string): Promise<number> {
    const { fleet } = this;
    try {
      assertAgentId(agentId);
      this.#namer.noteAgentId(agentId);
      this.#assertRoomFor(agentId);
      if (!existsSync(configPath)) {
        throw new Error(`Config not found: ${configPath}`);
      }
      const started = this.#launch(configPath, agentId)
        .then((worker) => this.#enter(configPath, agentId, worker))
        .finally(() => this.#starting.delete(agentId));
      this.#starting.set(
        agentId,
        started.catch(() => undefined),
      );
      const { pid } = await started;
      fleet.announce();
      return pid;
    } catch (error) {
      fleet.logger.error({ agent_id: agentId, error }, "agent_spawn_failed");
      throw error;
    }
  }

  /** A second process under one id would leave the first to nobody. */
  #assertRoomFor(agentId: string): void {
    const { agents, processes, config } = this.fleet;
    if (this.#closing.signal.aborted) {
      throw new Error("Manager is shutting down");
    }
    const process = processes.get(agentId);
    if (this.#starting.has(agentId) || (process !== undefined && process.exitCode === undefined)) {
      throw new Error(`Agent ${agentId} is already running`);
    }
    const arriving = [...this.#starting.keys()].filter((id) => !agents.has(id)).length;
    if (!agents.has(agentId) && agents.size + arriving >= config.max_agents) {
      throw new Error(`Max agents (${config.max_agents}) reached`);
    }
  }

  async #launch(configPath: string, agentId: string): Promise<WorkerProcess> {
    const { fleet } = this;
    const { config, options } = fleet;
    fleet.logger.info({ agent_id: agentId, config_path: configPath }, "spawning_agent");
    const { workerType, raw } = readWorkerConfig(configPath, fleet);
    const question = { agent_id: agentId, config_path: configPath, raw_config: raw };
    if ((await options.policy?.(question)) === false) {
      throw new Error(`Spawn rejected by policy for agent ${agentId}`);
    }
    // What the process before it left behind.
    await fleet.processes.get(agentId)?.stop(this.#timing.stopMs);
    const kind = workerKind(options.workers ?? {}, workerType, configPath);
    const worker = await startWorker({
      argv: (options.spawnCommand ?? nodeCommand)(kind.module, configPath, agentId),
      env: workerEnvironment(fleet, agentId, kind, raw, this.#naming),
      logPath: join(config.log_dir, `${agentId}.log`),
      limits: config,
    });
    if (this.#closing.signal.aborted) {
      await worker.stop(this.#timing.stopMs);
      throw new Error("Manager is shutting down");
    }
    fleet.logger.info({ agent_id: agentId, pid: worker.pid, worker_type: workerType }, "terminal.agent.spawned");
    return worker;
  }

  /** Note that agent `agentId` runs. */
  #enter(configPath: string, agentId: string, worker: WorkerProcess): WorkerProcess {
    const { agents, processes } = this.fleet;
    const now = this.fleet.now();
    const agent = agents.get(agentId) ?? newAgent(agentId, { config: configPath });
    Object.assign(agent, {
      pid: worker.pid,
      state: "running",
      // From here on it has as long as any other to say something.
      last_update_time: now,
      started_at: now,
      // How the process before it ended says nothing about this one. The
      // reference keeps that, and takes an agent for failed that has not.
      stopped_at: null,
      completed_at: null,
      error_message: null,
      error_type: null,
      error_timestamp: null,
      exit_reason: null,
    });
    agents.set(agentId, agent);
    processes.set(agentId, worker);
    this.lastConfig = configPath;
    return worker;
  }

  /** Have an agent wait to be started from `config`. */
  #enqueue(agentId: string, config: string): void {
    this.fleet.agents.set(agentId, newAgent(agentId, { pid: 0, config, state: "queued" }));
  }

  /** Keep track of `launch` until it is over. */
  #track(launch: Promise<unknown>): void {
    const over = launch.finally(() => this.#launches.delete(over));
    this.#launches.add(over);
  }

  /** Start several agents without being waited for, in place of those there were to be. */
  async startBatch(batch: Batch): Promise<void> {
    await this.cancelBatch();
    const cancelled = new AbortController();
    this.#batch = cancelled;
    this.#track(this.runBatch(batch, cancelled.signal));
  }

  /**
   * Start several agents, all of which are queued at once. One that does not start holds up no other.
   *
   * @returns How many of them started.
   */
  async runBatch({ configPaths, groupSize, groupDelayS, naming }: Batch, cancelled: AbortSignal): Promise<number> {
    const { fleet } = this;
    this.#naming = naming;
    const first = this.#namer.reserve(this.#known, configPaths.length);
    const queue = configPaths.map((config, index) => ({ id: agentIdAt(first + index), config, isQueued: false }));
    for (const next of queue) {
      if (!fleet.isFull) {
        this.#enqueue(next.id, next.config);
        next.isQueued = true;
      }
    }
    fleet.announce();
    let started = 0;
    for (const [index, { id, config, isQueued }] of queue.entries()) {
      if (index > 0 && index % groupSize === 0) {
        await sleep(groupDelayS * 1000, undefined, { signal: cancelled }).catch(() => undefined);
      }
      if (cancelled.aborted) {
        // Left as they are, they would be started later all the same.
        this.#neverStarted(id, { state: "stopped", exit_reason: "launch_cancelled" });
        continue;
      }
      // One that was queued and is no longer was started or removed by somebody else.
      if ((!isQueued || fleet.agents.get(id)?.state === "queued") && (await this.#startQueued(id, config))) {
        started += 1;
      }
    }
    fleet.logger.info({ started, total: queue.length }, "swarm_spawn_complete");
    return started;
  }

  /** Start no more of a batch, and wait for what is being started. */
  async cancelBatch(): Promise<void> {
    this.#batch?.abort();
    this.#batch = undefined;
    await Promise.all([...this.#launches, ...this.#starting.values()]);
  }

  /** Start `count` agents more from `config`, as far as there is room for them. */
  startMore(count: number, config: string): void {
    const { fleet } = this;
    for (let more = 0; more < count; more += 1) {
      if (fleet.isFull) {
        const { desiredAgents: desired, config: settings } = fleet;
        fleet.logger.warn({ desired, max_agents: settings.max_agents }, "desired_state_at_max_agents");
        return;
      }
      const id = this.allocateId();
      this.#enqueue(id, config);
      fleet.logger.info({ agent_id: id, deficit: count }, "desired_state_spawning");
      this.startQueued(id, config);
    }
  }

  /** Start an agent that is queued, without being waited for. */
  startQueued(agentId: string, config: string): void {
    this.#track(this.#startQueued(agentId, config));
  }

  async #startQueued(agentId: string, config: string): Promise<boolean> {
    try {
      await this.start(config, agentId);
      return true;
    } catch (error) {
      const why = `Launch failed: ${(error as Error).message}`;
      this.#neverStarted(agentId, { state: "error", error_message: why, exit_reason: "launch_failed" });
      return false;
    }
  }

  /** Note what became of an agent instead, unless somebody else has started it meanwhile. */
  #neverStarted(agentId: string, fields: Partial<AgentStatus>): void {
    const agent = this.fleet.agents.get(agentId);
    if (agent?.state === "queued") {
      Object.assign(agent, fields, { stopped_at: this.fleet.now() });
      this.fleet.announce();
    }
  }

  /** Once an agent that was told to has ended, start it again. */
  restart(agent: AgentStatus): void {
    const { agent_id: agentId, config } = agent;
    if (config && !this.#restarting.has(agentId)) {
      const wait = {};
      this.#restarting.set(agentId, wait);
      const isWanted = () => this.#restarting.get(agentId) === wait && !this.#closing.signal.aborted;
      void this.#startAgain(agentId, config, isWanted).finally(() => {
        if (this.#restarting.get(agentId) === wait) {
          this.#restarting.delete(agentId);
        }
      });
    }
  }

  async #startAgain(agentId: string, config: string, isWanted: () => boolean): Promise<void> {
    const { agents, logger } = this.fleet;
    const { restartMs, restartPollMs } = this.#timing;
    const until = performance.now() + restartMs;
    while (!TERMINAL_STATES.has(agents.get(agentId)?.state as string)) {
      if (performance.now() >= until) {
        logger.warn({ agent_id: agentId, timeout_s: restartMs / 1000 }, "respawn_after_restart_exit_timeout");
        return;
      }
      await sleep(restartPollMs, undefined, { ref: false });
      if (!agents.has(agentId) || !isWanted()) {
        return;
      }
    }
    // A worker may say that it has finished before its process has.
    await this.stop(agentId);
    const agent = agents.get(agentId);
    if (agent === undefined || !isWanted()) {
      return;
    }
    // What told the last process to end would have the next one end as well.
    dropCommand(agent);
    try {
      await this.start(config, agentId);
      logger.info({ agent_id: agentId }, "respawn_after_restart_complete");
    } catch (error) {
      logger.warn({ agent_id: agentId, config_path: config, error }, "respawn_after_restart_failed");
    }
  }

  /** Whether an agent is being started, or will be once it has ended. */
  isComing(agentId: string): boolean {
    return this.#starting.has(agentId) || this.#restarting.has(agentId);
  }

  /** Give back the account of an agent, if there is somebody to give it to. */
  release(agentId: string): void {
    const { logger, options } = this.fleet;
    try {
      if (options.releaseAccount?.(agentId)) {
        logger.info({ agent_id: agentId }, "manager_released_account");
      }
    } catch (error) {
      logger.warn({ agent_id: agentId, error }, "account_release_failed");
    }
  }

  /** End the process of an agent, also one that is only being started. The agent stays registered as it is. */
  async stop(agentId: string): Promise<void> {
    await this.#starting.get(agentId);
    await this.end(agentId, this.fleet.processes.get(agentId));
  }

  /** End `process`, which is or was that of an agent. */
  async end(agentId: string, process: WorkerProcess | undefined): Promise<void> {
    if (process === undefined) {
      return;
    }
    const asked = await process.stop(this.#timing.stopMs);
    if (this.fleet.processes.get(agentId) === process) {
      this.fleet.processes.delete(agentId);
    }
    const { logger } = this.fleet;
    if (asked) {
      logger.info({ agent_id: agentId }, "agent_terminated");
    } else {
      logger.warn({ agent_id: agentId }, "agent_force_killed");
    }
  }

  /**
   * End an agent, which stays registered as stopped.
   *
   * One without a process has none here to end: the pid it has is one that a
   * worker said it had.
   */
  async kill(agentId: string): Promise<void> {
    const { agents, logger } = this.fleet;
    logger.info({ agent_id: agentId }, "terminal.agent.killed");
    // It was to come back, and now is not.
    this.#restarting.delete(agentId);
    await this.stop(agentId);
    const agent = agents.get(agentId);
    if (agent !== undefined) {
      agent.state = "stopped";
      agent.stopped_at = this.fleet.now();
    }
    this.release(agentId);
    this.fleet.announce();
  }

  /**
   * End every agent there is a process of, and have it stay that way.
   *
   * The reference goes on wanting as many agents as there were, and starts them
   * all again a moment later.
   */
  async killAll(): Promise<{ killed: string[]; count: number }> {
    this.fleet.desiredAgents = 0;
    this.#restarting.clear();
    return this.#endAll();
  }

  async #endAll(): Promise<{ killed: string[]; count: number }> {
    await this.cancelBatch();
    const killed = [...this.fleet.processes.keys()];
    await Promise.all(killed.map((id) => this.kill(id)));
    return { killed, count: killed.length };
  }

  /** End every agent, and forget them all. */
  async clear(): Promise<{ cleared: number }> {
    await this.killAll();
    const { agents } = this.fleet;
    const cleared = agents.size;
    for (const id of agents.keys()) {
      this.forget(id);
    }
    this.fleet.announce();
    return { cleared };
  }

  /** Forget the agents that have finished. */
  async prune(): Promise<{ pruned: number; remaining: number }> {
    const { agents } = this.fleet;
    const finished = this.finished();
    await Promise.all(finished.map(({ agent_id: id }) => this.stop(id)));
    for (const { agent_id: id } of finished) {
      this.forget(id);
    }
    this.fleet.announce();
    return { pruned: finished.length, remaining: agents.size };
  }

  /** The agents that have finished for good. */
  finished(): AgentStatus[] {
    return [...this.fleet.agents.values()].filter(
      ({ agent_id: id, state }) => TERMINAL_STATES.has(state) && !this.isComing(id),
    );
  }

  /** Know nothing more of an agent. */
  forget(agentId: string): void {
    this.release(agentId);
    this.fleet.agents.delete(agentId);
  }

  /** Start nothing any more, and end all there is. How many there are to be is not changed. */
  async close(): Promise<void> {
    this.#closing.abort();
    await this.#endAll();
  }
}
