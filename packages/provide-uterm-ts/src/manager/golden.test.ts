//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The manager as a whole, step by step beside the reference. The generator tells what the steps are. */

import { mkdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import type { SocketConnection } from "../server/ws/connection.ts";
import { loadGolden } from "../testing/golden.ts";
import { managed } from "../testing/managed.ts";
import { isAlive, scratch, shell } from "../testing/manager.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import type { ManagerConfig } from "./config.ts";
import type { SwarmStatus } from "./fleet.ts";
import { askOverHttp, callManagerTool } from "./tools.ts";

/** What is to be done, and with it what the reference found. */
interface Step {
  do: "ask" | "socket" | "fleet" | "rounds" | "until" | "wait" | "forget_queue" | "stop" | "start";
  method?: string;
  path?: string;
  query?: Record<string, string>;
  headers?: Record<string, string>;
  body?: unknown;
  count?: number;
  agent?: string;
  state?: string;
  watched?: boolean;
  seconds?: number;
}

interface Scenario {
  name: string;
  config: Partial<ManagerConfig>;
  env: Record<string, string>;
  state?: unknown;
  steps: Step[];
}

interface ManagerGolden {
  workers: Record<string, number | null>;
  configs: Record<string, string>;
  links: Record<string, string>;
  host: string;
  scenarios: Scenario[];
  tools: {
    tool: string;
    args: Record<string, unknown>;
    method: string;
    target: string;
    body: unknown;
    authorization: string;
  }[];
}

const golden = loadGolden<ManagerGolden>("manager_golden.json");

/** What of a step the reference found. */
function foundBy({ do: _, method, path, query, headers, body, count, agent, state, watched, seconds, ...found }: Step) {
  return found;
}

/** What the fleet is asked for: how many there are, and of each agent the rest. */
const COUNTS = ["total_agents", "running", "completed", "errors", "stopped", "desired_agents", "swarm_paused"] as const;
const TOLD = ["state", "config", "paused", "exit_reason", "error_message", "error_type"] as const;

/** The fields `names` of `value`. */
function only<K extends string>(value: Readonly<Record<K, unknown>>, names: readonly K[]) {
  return Object.fromEntries(names.map((name) => [name, value[name]]));
}

const TIMES = new Set([
  "last_update_time",
  "started_at",
  "stopped_at",
  "completed_at",
  "queued_at",
  "updated_at",
  "error_timestamp",
]);

/** What each kind of worker does. */
const SCRIPTS = Object.entries(golden.workers).map(
  ([kind, code]) => [kind, code === null ? "exec sleep 600" : `exit ${code}`] as const,
);

/** A manager that goes through the steps of one scenario. */
class Run {
  readonly #scenario: Scenario;
  readonly #directory = scratch();
  readonly #configs = join(this.#directory, "configs");
  readonly #pids = new Set<number>();
  #made: ReturnType<typeof managed>;

  constructor(scenario: Scenario) {
    this.#scenario = scenario;
    mkdirSync(this.#configs);
    writeFileSync(join(this.#directory, "outside.yaml"), golden.configs["idle.yaml"] as string);
    for (const [name, text] of Object.entries(golden.configs)) {
      writeFileSync(join(this.#configs, name), text);
    }
    for (const [name, target] of Object.entries(golden.links)) {
      symlinkSync(target, join(this.#configs, name));
    }
    if (scenario.state !== undefined) {
      writeFileSync(this.#stateFile, JSON.stringify(this.#placed(scenario.state)));
    }
    this.#made = this.#start();
  }

  get #stateFile(): string {
    return join(this.#directory, "state.json");
  }

  #start() {
    const { config, env } = this.#scenario;
    const workers = Object.fromEntries(SCRIPTS.map(([kind]) => [kind, { module: kind }]));
    const commands = new Map(SCRIPTS.map(([kind, script]) => [kind, shell(script)]));
    return managed(
      {
        config: { state_file: this.#stateFile, ...config },
        options: {
          env: { PATH: process.env.PATH, ...env },
          workers,
          spawnCommand: (module, path, id) => commands.get(module)?.(module, path, id) as string[],
        },
      },
      this.#directory,
    );
  }

  /** `value` with the directory in it. */
  #placed(value: unknown): unknown {
    return JSON.parse(JSON.stringify(value).replaceAll("{configs}", this.#configs));
  }

  /** `value` without what differs from one run to the next. */
  #masked(value: unknown, name = ""): unknown {
    if (Array.isArray(value)) {
      return value.map((one) => this.#masked(one));
    }
    if (typeof value === "object" && value !== null) {
      return Object.fromEntries(Object.entries(value).map(([key, one]) => [key, this.#masked(one, key)]));
    }
    if (typeof value === "string") {
      return value.replaceAll(this.#configs, "{configs}");
    }
    if (name === "pid" && value) {
      this.#pids.add(value as number);
      return "<pid>";
    }
    return TIMES.has(name) && value ? "<time>" : value;
  }

  #request({ method = "GET", path, query = {}, headers = {}, body }: Step): Request {
    const url = new URL(path as string, `http://${golden.host}`);
    for (const [name, value] of Object.entries(this.#placed(query) as Record<string, string>)) {
      url.searchParams.set(name, value);
    }
    return new Request(url, {
      method,
      headers: { host: golden.host, ...(body !== undefined && { "content-type": "application/json" }), ...headers },
      ...(body !== undefined && { body: JSON.stringify(this.#placed(body)) }),
    });
  }

  /** What `step` finds. */
  async find(step: Step): Promise<Record<string, unknown>> {
    const { app } = this.#made;
    const { fleet, launcher } = app.manager;
    switch (step.do) {
      case "ask": {
        const answer = await app.handle(this.#request(step));
        return { status: answer.status, answer: this.#masked(await answer.json()) };
      }
      case "socket":
        return this.#knock(step);
      case "fleet": {
        const status = this.#masked(fleet.status()) as SwarmStatus;
        const agents = Object.fromEntries(status.agents.map((agent) => [agent.agent_id, only(agent, TOLD)]));
        return { fleet: only(status, COUNTS), agents };
      }
      case "rounds":
        for (let round = 0; round < (step.count as number); round += 1) {
          await app.manager.round();
        }
        return {};
      case "until":
        await vi.waitFor(
          async () => {
            await (step.watched && app.manager.round());
            expect(fleet.agents.get(step.agent as string)?.state).toBe(step.state);
          },
          { timeout: 10_000, interval: 10 },
        );
        return {};
      case "wait":
        await sleep((step.seconds as number) * 1000);
        return {};
      case "forget_queue":
        fleet.options.queuedLaunchDelayS = 0;
        return {};
      case "stop": {
        for (const { pid } of fleet.processes.values()) {
          this.#pids.add(pid);
        }
        // Nothing happens in between: what begins with it, ends with it.
        const stop = await app.start();
        await stop();
        const { desired_agents, swarm_paused, bust_respawn, agents } = JSON.parse(
          readFileSync(this.#stateFile, "utf8"),
        ) as SwarmStatus;
        const states = Object.fromEntries(Object.entries(agents).map(([id, { state }]) => [id, state]));
        return {
          still_running: [...this.#pids].filter(isAlive).length,
          saved: { desired_agents, swarm_paused, bust_respawn, states },
        };
      }
      case "start":
        await launcher.close();
        this.#made = this.#start();
        return {};
    }
  }

  async #knock(step: Step): Promise<Record<string, unknown>> {
    const answer = await this.#made.app.upgrade(this.#request(step));
    if (answer instanceof Response) {
      return { status: answer.status };
    }
    const close = vi.fn();
    await answer({ close, sendText: async () => undefined } as unknown as SocketConnection, AbortSignal.abort());
    return close.mock.calls.length > 0 ? { closed: close.mock.calls[0]?.[0] } : { open: true };
  }
}

describe("a manager beside the reference", () => {
  it.each(golden.scenarios)("$name", async (scenario) => {
    const run = new Run(scenario);
    for (const [index, step] of scenario.steps.entries()) {
      expect(await run.find(step), `step ${index}: ${step.do} ${step.path ?? ""}`).toEqual(foundBy(step));
    }
  });
});

describe("the tools of a model beside the reference", () => {
  const wire = new OutboundWire(["manager.example"]);
  beforeAll(() => wire.listen());
  afterAll(() => wire.close());

  it.each(golden.tools)("$tool $args", async ({ tool, args, method, target, body, authorization }) => {
    wire.reset();
    wire.answer = () => ({ body: "{}" });
    const ask = askOverHttp({
      baseUrl: "http://manager.example",
      token: "operator", // pragma: allowlist secret
      resolve: async () => ["93.184.216.34"],
      dial: wire.dialler(false),
    });
    await callManagerTool(ask, tool, args);
    expect(wire.arrived).toMatchObject([{ method, target, headers: { authorization } }]);
    expect(JSON.parse(wire.arrived[0]?.body || "null")).toEqual(body);
  });
});
