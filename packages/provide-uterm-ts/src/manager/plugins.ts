//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a game puts into a manager of its own: port of `provide.uterm.manager.protocols`. */

import type { OutboundWay } from "../egress/index.ts";
import type { Logger } from "../telemetry/index.ts";
import type { AgentStatus } from "./agent.ts";
import type { SwarmStatus } from "./fleet.ts";
import type { SpawnPolicy } from "./spawn-policy.ts";
import type { SampleRow, TimeseriesReader } from "./timeseries.ts";

/** A kind of worker, which configurations name as their `worker_type`. */
export interface WorkerKind {
  /** What the worker runs. For the usual command, the path of a module for Node. */
  module: string;
  /** Add to the environment of a worker that is about to start. */
  configureEnv?(env: Record<string, string>, agent: AgentStatus, rawConfig: Record<string, unknown>): void;
}

/** Makes the command line of a worker. */
export type SpawnCommand = (module: string, configPath: string, agentId: string) => readonly string[];

/** What the samples of a fleet hold, and what is made of them. */
export interface TimeseriesPlugin {
  row(status: SwarmStatus, reason: string): SampleRow;
  summary(samples: TimeseriesReader, windowMinutes: number): Record<string, unknown>;
}

/** Agents that run in this very process, and are told what to do at once. */
export interface LocalAgents<Agent = unknown> {
  /** The one that `status` is of, if it runs here. */
  resolve(status: AgentStatus): Agent | undefined;
  /** Have it do something. An answer with an `error` is a refusal. */
  dispatch(agent: Agent, command: string, args: Record<string, unknown>): Promise<Record<string, unknown>>;
  /** What is shown of an agent, which may not run here. */
  details(status: AgentStatus, agent: Agent | undefined): Record<string, unknown>;
  /** What it can do, for one that runs here. */
  describe?(agent: Agent | undefined): Record<string, unknown> | undefined;
}

/** All a manager may be given besides its configuration. */
export interface ManagerOptions {
  /** The kinds of workers there are. Without one, nothing can be started. */
  workers?: Readonly<Record<string, WorkerKind>> | undefined;
  /** `node <module> --config <path> --agent-id <id>` unless it is something else. */
  spawnCommand?: SpawnCommand | undefined;
  /** Who is asked before an agent is started, unless the configuration names a webhook for it. */
  policy?: SpawnPolicy | undefined;
  /** Takes note of what a worker reports that is not of every agent. */
  applyReport?: ((agent: AgentStatus, report: Readonly<Record<string, unknown>>) => void) | undefined;
  timeseries?: TimeseriesPlugin | undefined;
  /** Gives back the account an agent had, and tells whether it had one. */
  releaseAccount?: ((agentId: string) => boolean) | undefined;
  /** What is kept of an agent from one session to the next. */
  loadIdentity?: ((agentId: string) => Record<string, unknown> | undefined) | undefined;
  localAgents?: LocalAgents | undefined;
  /** The variables the manager reads, and hands some of on to workers. Those of this process unless given. */
  env?: Readonly<Record<string, string | undefined>> | undefined;
  /** Wall-clock seconds. */
  now?: (() => number) | undefined;
  logger?: Logger | undefined;
  /** How the policy webhook is reached. */
  outbound?: OutboundWay | undefined;
  /** How long an agent is queued before it is started by itself, in seconds. */
  queuedLaunchDelayS?: number | undefined;
}
