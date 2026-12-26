//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { mkdirSync, readdirSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { configIn, IDLE, isAlive, placedIn, scratch, shell } from "../testing/manager.ts";
import { recording } from "../testing/recording-logger.ts";
import { type AgentStatus, newAgent } from "./agent.ts";
import { type ManagerConfig, managerConfig } from "./config.ts";
import { Fleet } from "./fleet.ts";
import { Launcher } from "./launcher.ts";
import { Monitor, noteExit, ROUNDS_PER_CLEANUP, WORKER_LOG_RETENTION_S } from "./monitor.ts";
import type { ManagerOptions } from "./plugins.ts";

type Options = Omit<ManagerOptions, "logger" | "now">;

function setUp(options: Options = {}, more: Partial<ManagerConfig> = {}) {
  const directory = scratch();
  const clock = { now: 1_000_000 };
  const { logger, events } = recording();
  const released: string[] = [];
  const fleet = new Fleet(managerConfig({ ...placedIn(directory), ...more }), {
    logger,
    now: () => clock.now,
    env: { PATH: process.env.PATH },
    workers: { default: { module: "worker.mjs" } },
    spawnCommand: IDLE,
    releaseAccount: (id) => released.push(id) > 0,
    ...options,
  });
  const launcher = new Launcher(fleet, { restartPollMs: 5 });
  onTestFinished(() => launcher.close());
  /** Know of an agent that was heard of just now, unless something else is said of it. */
  const add = (id: string, state: string, fields: Partial<AgentStatus> = {}) => {
    const agent = newAgent(id, { state, last_update_time: clock.now, ...fields });
    fleet.agents.set(id, agent);
    return agent;
  };
  return {
    directory,
    clock,
    fleet,
    launcher,
    events,
    released,
    add,
    monitor: new Monitor(launcher),
    config: configIn(directory),
  };
}

function states({ agents }: Fleet): Record<string, string> {
  return Object.fromEntries([...agents].map(([id, { state }]) => [id, state]));
}

describe("noteExit", () => {
  it.each([
    [0, {}, { state: "completed", exit_reason: "target_reached", completed_at: 5, stopped_at: 5 }],
    [0, { exit_reason: "won" }, { state: "completed", exit_reason: "won" }],
    [0, { error_message: "lost" }, { state: "error", exit_reason: "reported_error_then_exit_0", stopped_at: null }],
    [0, { state: "error", exit_reason: "own" }, { state: "error", exit_reason: "own" }],
    [3, {}, { state: "error", exit_reason: "exit_code_3", error_message: "Process exited with code 3", stopped_at: 5 }],
    [-9, { exit_reason: "r", error_message: "m" }, { state: "error", exit_reason: "r", error_message: "m" }],
  ])("code %i of an agent with %j", (code, fields, expected) => {
    const agent = newAgent("a", { state: "running", ...fields });
    noteExit(agent, code, 5);
    expect(agent).toMatchObject(expected);
  });
});

describe("a round of the monitor", () => {
  it("notes who has ended, and gives their account back", async () => {
    const { fleet, launcher, monitor, config, events, released } = setUp({ spawnCommand: shell("exit 3") });
    await Promise.all([launcher.start(config, "a"), launcher.start(config, "b")]);
    fleet.agents.delete("b");
    await vi.waitFor(() => expect([...fleet.processes.values()].every((one) => one.exitCode === 3)).toBe(true));
    await monitor.round();
    expect(fleet.agents.get("a")).toMatchObject({ state: "error", exit_reason: "exit_code_3" });
    expect(fleet.processes.size).toBe(0);
    expect(events("terminal.agent.exited")).toEqual([
      { agent_id: "a", exit_code: 3 },
      { agent_id: "b", exit_code: 3 },
    ]);
    expect(released).toEqual(["a"]);
  });

  it("leaves one alone that somebody is ending", async () => {
    const { fleet, launcher, monitor, config, events } = setUp();
    await launcher.start(config, "a");
    const killing = launcher.kill("a");
    await monitor.round();
    await killing;
    expect(events("terminal.agent.exited")).toEqual([]);
    expect(states(fleet)).toEqual({ a: "stopped" });
  });

  it("ends those that have said nothing for too long", async () => {
    const { clock, fleet, launcher, monitor, config, add, released, events } = setUp({}, { heartbeat_timeout_s: 60 });
    await launcher.start(config, "a");
    const { pid } = fleet.processes.get("a") as { pid: number };
    add("b", "blocked");
    add("c", "queued");
    clock.now += 60;
    await monitor.round();
    expect(states(fleet)).toEqual({ a: "running", b: "blocked", c: "queued" });
    clock.now += 1;
    (fleet.agents.get("b") as AgentStatus).last_update_time = clock.now;
    await monitor.round();
    expect(fleet.agents.get("a")).toMatchObject({
      state: "error",
      error_message: "No heartbeat in 60s - agent process may have crashed or is stuck",
      error_type: "HeartbeatTimeout",
      error_timestamp: clock.now,
      exit_reason: "heartbeat_timeout",
      stopped_at: clock.now,
    });
    expect([isAlive(pid), fleet.processes.size]).toEqual([false, 0]);
    expect(states(fleet)).toMatchObject({ b: "blocked", c: "queued" });
    expect(released).toEqual(["a"]);
    expect(events("agent_heartbeat_timeout")).toEqual([{ agent_id: "a", timeout_s: 60 }]);
  });

  it("starts those that were queued and forgotten", async () => {
    const { clock, fleet, launcher, monitor, config, add } = setUp({ queuedLaunchDelayS: 30 });
    add("a", "queued", { pid: 0, config });
    add("b", "queued", { pid: 0 });
    add("c", "queued", { pid: 7 });
    add("d", "queued", { pid: 0, config });
    await monitor.round();
    clock.now += 29;
    fleet.agents.delete("d");
    await monitor.round();
    expect(states(fleet)).toEqual({ a: "queued", b: "queued", c: "queued" });
    add("d", "queued", { pid: 0, config });
    clock.now += 1;
    await monitor.round();
    await launcher.cancelBatch();
    expect(states(fleet)).toEqual({ a: "running", b: "stopped", c: "queued", d: "queued" });
    expect(fleet.agents.get("b")).toMatchObject({ exit_reason: "no_config" });
  });

  it("does not start them when their number is looked after, but after half a minute otherwise", async () => {
    const { clock, fleet, launcher, monitor, config, add } = setUp();
    add("a", "queued", { pid: 0, config });
    fleet.desiredAgents = 1;
    await monitor.round();
    clock.now += 30;
    await monitor.round();
    expect(states(fleet)).toEqual({ a: "queued" });
    fleet.desiredAgents = 0;
    await monitor.round();
    clock.now += 30;
    await monitor.round();
    await launcher.cancelBatch();
    expect(states(fleet)).toEqual({ a: "running" });
  });

  it("ends those that are bust, when it is told to", async () => {
    const { fleet, monitor, add, released } = setUp();
    add("a", "running", { activity_context: "bust" });
    add("b", "running", { activity_context: "TRADING" });
    add("c", "blocked", { activity_context: "BUST" });
    await monitor.round();
    fleet.bustRespawn = true;
    fleet.paused = true;
    await monitor.round();
    expect(states(fleet)).toEqual({ a: "running", b: "running", c: "blocked" });
    fleet.paused = false;
    await monitor.round();
    expect(fleet.agents.get("a")).toMatchObject({ state: "stopped", exit_reason: "bust_respawn" });
    expect(states(fleet)).toMatchObject({ b: "running", c: "blocked" });
    expect(released).toEqual(["a"]);
  });
});

describe("the size of the fleet", () => {
  it("is brought up to what it is to be, in place of those that have finished", async () => {
    const { fleet, launcher, monitor, config, add, released } = setUp();
    await launcher.start(config, "agent_000");
    const { pid } = fleet.processes.get("agent_000") as { pid: number };
    Object.assign(fleet.agents.get("agent_000") as object, { state: "completed" });
    add("agent_001", "running");
    fleet.desiredAgents = 3;
    fleet.paused = true;
    await monitor.round();
    expect(states(fleet)).toEqual({ agent_000: "completed", agent_001: "running" });
    fleet.paused = false;
    await monitor.round();
    await launcher.cancelBatch();
    expect(states(fleet)).toEqual({ agent_001: "running", agent_002: "running", agent_003: "running" });
    expect(fleet.agents.get("agent_002")).toMatchObject({ config });
    expect(isAlive(pid)).toBe(false);
    expect(released).toEqual(["agent_000"]);
  });

  it("is made of what the last one was started from when nobody is left", async () => {
    const { fleet, launcher, monitor, config } = setUp();
    fleet.desiredAgents = 1;
    await monitor.round();
    expect(fleet.agents.size).toBe(0);
    launcher.lastConfig = config;
    await monitor.round();
    await launcher.cancelBatch();
    expect(states(fleet)).toEqual({ agent_000: "running" });
  });

  it("is brought down by the last ones", async () => {
    const { fleet, launcher, monitor, config, add } = setUp();
    add("a", "running");
    add("b", "blocked");
    await launcher.start(config, "c");
    fleet.desiredAgents = 3;
    await monitor.round();
    expect(fleet.agents.size).toBe(3);
    fleet.desiredAgents = 1;
    await monitor.round();
    expect(states(fleet)).toEqual({ a: "running" });
    expect(fleet.processes.size).toBe(0);
  });

  it("counts one that is to be started again", async () => {
    const { fleet, launcher, monitor, config, events } = setUp();
    await launcher.start(config, "a");
    const agent = fleet.agents.get("a") as AgentStatus;
    fleet.desiredAgents = 1;
    launcher.restart(agent);
    agent.state = "completed";
    await monitor.round();
    await vi.waitFor(() => expect(events("respawn_after_restart_complete")).toHaveLength(1));
    expect(states(fleet)).toEqual({ a: "running" });
  });
});

describe("the logs of workers", () => {
  it("are deleted once they are old and nobody's", async () => {
    const { clock, directory, monitor, add, events } = setUp();
    const rounds = async () => {
      for (let round = 0; round < ROUNDS_PER_CLEANUP; round += 1) {
        await monitor.round();
      }
    };
    // Nothing is there yet.
    await rounds();
    const logs = join(directory, "logs");
    mkdirSync(join(logs, "dir.log"), { recursive: true });
    add("known", "stopped");
    const old = clock.now - WORKER_LOG_RETENTION_S - 1;
    for (const [name, modified] of [
      ["known.log", old],
      ["known.log.prev", old],
      ["gone.log", old],
      ["fresh.log", old + 2],
      ["notes.txt", old],
    ] as const) {
      writeFileSync(join(logs, name), "");
      utimesSync(join(logs, name), modified, modified);
    }
    symlinkSync(join(logs, "nowhere"), join(logs, "link.log"));
    await rounds();
    expect(readdirSync(logs).sort()).toEqual(["dir.log", "fresh.log", "known.log", "link.log", "notes.txt"]);
    expect(events("worker_log_cleanup")).toEqual([{ deleted: 2 }]);
  });
});
