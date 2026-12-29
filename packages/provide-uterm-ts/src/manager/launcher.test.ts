//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { rmSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { loadGolden } from "../testing/golden.ts";
import { configIn, IDLE, isAlive, placedIn, readOnce, scratch, shell } from "../testing/manager.ts";
import { recording } from "../testing/recording-logger.ts";
import { settled } from "../testing/socket-harness.ts";
import { newAgent } from "./agent.ts";
import { queueCommand } from "./commands.ts";
import { type ManagerConfig, managerConfig } from "./config.ts";
import { Fleet } from "./fleet.ts";
import { type Batch, Launcher, type LauncherTiming } from "./launcher.ts";
import type { ManagerOptions } from "./plugins.ts";
import { WorkerProcess } from "./worker-process.ts";

type Options = Omit<ManagerOptions, "logger" | "now">;

/** What starts workers, which are ended with the test, and a configuration to start them from. */
function setUp(options: Options = {}, more: Partial<ManagerConfig> = {}, timing: Partial<LauncherTiming> = {}) {
  const directory = scratch();
  const { logger, events, lines } = recording();
  const fleet = new Fleet(managerConfig({ ...placedIn(directory), ...more }), {
    logger,
    now: () => 1000,
    env: { PATH: process.env.PATH },
    workers: { default: { module: "worker.mjs" } },
    spawnCommand: IDLE,
    ...options,
  });
  const launcher = new Launcher(fleet, { restartPollMs: 5, ...timing });
  onTestFinished(() => launcher.close());
  const pidOf = (id: string) => fleet.processes.get(id)?.pid as number;
  return { directory, fleet, launcher, events, lines, pidOf, config: configIn(directory) };
}

/** What is known of each agent, by its id. */
function states({ agents }: Fleet): Record<string, string> {
  return Object.fromEntries([...agents].map(([id, { state }]) => [id, state]));
}

const NAMING = { style: "", base: "" };

/** Something that waits until it is let go. */
function held() {
  let release!: (allowed: boolean) => void;
  const answer = new Promise<boolean>((resolve) => {
    release = resolve;
  });
  return { policy: () => answer, release };
}

describe("starting an agent", () => {
  it("has it run, and known", async () => {
    const { fleet, launcher, config, pidOf, events } = setUp();
    const heard: string[] = [];
    fleet.listen(async (status) => void heard.push(status));
    await launcher.start(config, "agent_001");
    expect(events("spawning_agent")).toEqual([{ agent_id: "agent_001" }]);
    const pid = pidOf("agent_001");
    expect(isAlive(pid)).toBe(true);
    expect(fleet.agents.get("agent_001")).toEqual(
      newAgent("agent_001", { config, pid, state: "running", started_at: 1000, last_update_time: 1000 }),
    );
    expect(launcher.lastConfig).toBe(config);
    expect(heard).toHaveLength(1);
    expect(launcher.allocateId()).toBe("agent_002");
    await launcher.kill("agent_001");
    expect(isAlive(pid)).toBe(false);
    expect(fleet.agents.get("agent_001")).toMatchObject({ state: "stopped", stopped_at: 1000 });
    expect(fleet.processes.size).toBe(0);
  });

  it("runs a module of Node's with the configuration and the id, which no shell reads", async () => {
    const { directory, launcher } = setUp({
      workers: { default: { module: join(import.meta.dirname, "../testing/echo-worker.mjs") } },
      spawnCommand: undefined,
    });
    const config = configIn(directory, "$(touch pwned); `id`.yaml");
    await launcher.start(config, "agent_001");
    const said = await readOnce(join(directory, "logs", "agent_001.log"), "\n");
    expect(JSON.parse(said)).toEqual(["--config", config, "--agent-id", "agent_001"]);
  });

  it("is known by what it runs from, also when that was something else before", async () => {
    const { directory, fleet, launcher, config } = setUp();
    await launcher.start(config, "a");
    await launcher.kill("a");
    const other = configIn(directory, "other.yaml");
    await launcher.start(other, "a");
    expect(fleet.agents.get("a")).toMatchObject({ config: other });
  });

  it("forgets how the process before it ended", async () => {
    const { fleet, launcher, config } = setUp();
    const ended = { stopped_at: 1, completed_at: 1, error_message: "x", error_type: "y", error_timestamp: 1 };
    fleet.agents.set("a", newAgent("a", { state: "error", exit_reason: "z", level: 3, ...ended }));
    await launcher.start(config, "a");
    expect(fleet.agents.get("a")).toMatchObject({
      state: "running",
      exit_reason: null,
      error_message: null,
      completed_at: null,
      level: 3,
    });
  });

  it.each([
    ["an id that is a path", {}, {}, "../a", "Invalid agent id: '../a'"],
    ["no kind of worker", { workers: undefined }, {}, "a", "Unknown worker_type 'default'"],
    ["a program that is not there", { spawnCommand: () => ["/no/such"] }, {}, "a", "ENOENT"],
    ["a policy that says no", { policy: async () => false }, {}, "a", "Spawn rejected by policy for agent a"],
    ["a full fleet", {}, { max_agents: 0 }, "a", "Max agents (0) reached"],
  ] as const)("fails with %s, and says so in the log", async (_, options, more, id, message) => {
    const { fleet, launcher, config, events } = setUp(options as Options, more);
    await expect(launcher.start(config, id)).rejects.toThrow(message);
    expect(events("agent_spawn_failed")).toMatchObject([{ agent_id: id }]);
    expect(JSON.stringify(events("spawning_agent"))).not.toContain(config);
    expect([fleet.agents.size, fleet.processes.size]).toEqual([0, 0]);
    expect(launcher.isComing(id)).toBe(false);
  });

  it("fails without its configuration", async () => {
    const { launcher, config } = setUp();
    rmSync(config);
    await expect(launcher.start(config, "a")).rejects.toThrow(`Config not found: ${config}`);
  });

  it("never has two processes under one id", async () => {
    const { policy, release } = held();
    const { launcher, config } = setUp({ policy });
    const first = launcher.start(config, "a");
    await expect(launcher.start(config, "a")).rejects.toThrow("Agent a is already running");
    release(true);
    await first;
    await expect(launcher.start(config, "a")).rejects.toThrow("Agent a is already running");
  });

  it("counts those that are being started, and has room for one that is known", async () => {
    const { policy, release } = held();
    const { fleet, launcher, config } = setUp({ policy }, { max_agents: 2 });
    fleet.agents.set("b", newAgent("b", { state: "queued" }));
    const both = [launcher.start(config, "a"), launcher.start(config, "b")];
    await expect(launcher.start(config, "c")).rejects.toThrow("Max agents (2) reached");
    release(true);
    await Promise.all(both);
    expect(states(fleet)).toEqual({ a: "running", b: "running" });
  });

  it("ends what the process before it left behind", async () => {
    const { directory, fleet, launcher, config } = setUp({ spawnCommand: shell("sleep 60 & echo ready") });
    await launcher.start(config, "a");
    const before = fleet.processes.get("a") as WorkerProcess;
    await readOnce(join(directory, "logs", "a.log"), "ready");
    await vi.waitFor(() => expect(before.exitCode).toBe(0));
    expect(isAlive(-before.pid)).toBe(true);
    await launcher.start(config, "a");
    expect(isAlive(-before.pid)).toBe(false);
  });
});

describe("ending an agent", () => {
  it("waits for one that is being started", async () => {
    const { policy, release } = held();
    const { fleet, launcher, config } = setUp({ policy });
    const starting = launcher.start(config, "a");
    const killing = launcher.kill("a");
    release(true);
    await Promise.all([starting, killing]);
    expect(states(fleet)).toEqual({ a: "stopped" });
    expect(fleet.processes.size).toBe(0);
  });

  it("does so by force when it has to", async () => {
    const { directory, launcher, config, events } = setUp(
      { spawnCommand: shell('trap "" TERM; echo ready; while :; do sleep 0.1; done') },
      {},
      { stopMs: 50 },
    );
    await launcher.start(config, "a");
    await readOnce(join(directory, "logs", "a.log"), "ready");
    await launcher.kill("a");
    expect(events("agent_force_killed")).toHaveLength(1);
  });

  it("gives its account back, and goes on when that fails", async () => {
    const released: string[] = [];
    const { launcher, events } = setUp({
      releaseAccount: (id) => {
        released.push(id);
        if (id === "c") {
          throw new Error("the pool is gone");
        }
        return id === "a";
      },
    });
    for (const id of ["a", "b", "c"]) {
      await launcher.kill(id);
    }
    expect(released).toEqual(["a", "b", "c"]);
    expect(events("manager_released_account")).toEqual([{ agent_id: "a" }]);
    expect(events("account_release_failed")).toMatchObject([{ agent_id: "c" }]);
  });

  const golden = loadGolden<{
    agent_stop: {
      name: string;
      reported_pid: number;
      spawned_pid: number | null;
      signalled: { pid: number; signal: string }[];
      state: string;
    }[];
  }>("security_platform_golden.json");

  it.each(golden.agent_stop)("signals only what was started here: $name", async (row) => {
    const { fleet, launcher } = setUp();
    fleet.agents.set("agent_001", newAgent("agent_001", { pid: row.reported_pid, state: "running" }));
    const child = Object.assign(new (await import("node:events")).EventEmitter(), { pid: row.spawned_pid });
    const signalled: { pid: number; signal: string }[] = [];
    const kill = vi.spyOn(process, "kill").mockImplementation((pid, signal) => {
      if (signal === 0) {
        throw new Error("gone");
      }
      signalled.push({ pid: -pid, signal: signal as string });
      child.emit("exit", null, signal);
      return true;
    });
    onTestFinished(() => kill.mockRestore());
    if (row.spawned_pid !== null) {
      fleet.processes.set("agent_001", new WorkerProcess(child as never, "linux"));
    }
    await launcher.kill("agent_001");
    expect(signalled).toEqual(row.signalled);
    expect(states(fleet)).toEqual({ agent_001: row.state });
  });
});

describe("starting several agents", () => {
  const batch = (configPaths: string[], more: Partial<Batch> = {}): Batch => ({
    configPaths,
    groupSize: 1,
    groupDelayS: 0,
    naming: NAMING,
    ...more,
  });

  it("queues them all, and starts one group after the other", async () => {
    const { fleet, launcher, config, events } = setUp();
    const never = new AbortController().signal;
    const running = launcher.runBatch(batch([config, config, config], { groupSize: 2, groupDelayS: 0.05 }), never);
    expect(states(fleet)).toEqual({ agent_000: "queued", agent_001: "queued", agent_002: "queued" });
    expect(await running).toBe(3);
    expect(states(fleet)).toEqual({ agent_000: "running", agent_001: "running", agent_002: "running" });
    expect(events("swarm_spawn_complete")).toEqual([{ started: 3, total: 3 }]);
  });

  it("goes on after one that fails, and says what became of it", async () => {
    const { fleet, launcher, config } = setUp({}, { max_agents: 2 });
    const never = new AbortController().signal;
    expect(await launcher.runBatch(batch(["/none.yaml", config, config]), never)).toBe(1);
    expect(fleet.agents.get("agent_000")).toMatchObject({
      state: "error",
      error_message: "Launch failed: Config not found: /none.yaml",
      exit_reason: "launch_failed",
      stopped_at: 1000,
    });
    // There was no room for the third.
    expect(states(fleet)).toEqual({ agent_000: "error", agent_001: "running" });
  });

  it("gives way to the next batch, whose agents are not mistaken for it", async () => {
    const { fleet, launcher, config } = setUp();
    await launcher.startBatch(batch([config, config], { groupDelayS: 60 }));
    await vi.waitFor(() => expect(states(fleet)).toEqual({ agent_000: "running", agent_001: "queued" }));
    await launcher.startBatch(batch([config]));
    await vi.waitFor(() =>
      expect(states(fleet)).toEqual({ agent_000: "running", agent_001: "stopped", agent_002: "running" }),
    );
    expect(fleet.agents.get("agent_001")).toMatchObject({ exit_reason: "launch_cancelled" });
  });

  it("does not start one that was removed meanwhile", async () => {
    const { fleet, launcher, config } = setUp();
    const never = new AbortController().signal;
    const running = launcher.runBatch(batch([config, config], { groupDelayS: 0.05 }), never);
    launcher.forget("agent_001");
    expect(await running).toBe(1);
    expect(states(fleet)).toEqual({ agent_000: "running" });
  });

  it("tells the workers how to name themselves", async () => {
    const { directory, launcher, config } = setUp({ spawnCommand: shell('echo "$UTERM_NAME_STYLE $UTERM_NAME_BASE"') });
    await launcher.startBatch(batch([config], { naming: { style: "themed", base: "crew" } }));
    await vi.waitFor(() => expect(launcher.lastConfig).toBe(config));
    expect(await readOnce(join(directory, "logs", "agent_000.log"), "\n")).toBe("themed crew\n");
  });
});

describe("starting more agents", () => {
  it("does so as far as there is room", async () => {
    const { fleet, launcher, config, events } = setUp({}, { max_agents: 2 });
    launcher.startMore(3, config);
    expect(states(fleet)).toEqual({ agent_000: "queued", agent_001: "queued" });
    expect(events("desired_state_at_max_agents")).toEqual([{ desired: 0, max_agents: 2 }]);
    await launcher.cancelBatch();
    expect(states(fleet)).toEqual({ agent_000: "running", agent_001: "running" });
  });

  it("leaves alone what somebody else has started", async () => {
    const { fleet, launcher, config } = setUp();
    await launcher.start(config, "a");
    launcher.startQueued("a", config);
    launcher.startQueued("b", "/none.yaml");
    await launcher.cancelBatch();
    expect(states(fleet)).toEqual({ a: "running" });
  });
});

describe("starting an agent again", () => {
  it("waits until it has ended, and does not give it the command that ended it", async () => {
    const { fleet, launcher, config, pidOf, events } = setUp();
    await launcher.start(config, "a");
    const agent = fleet.agents.get("a") as ReturnType<typeof newAgent>;
    const before = pidOf("a");
    queueCommand(agent, "restart", {}, 1);
    launcher.restart(agent);
    launcher.restart(agent);
    expect(launcher.isComing("a")).toBe(true);
    // It says that it has finished, and its process goes on.
    agent.state = "completed";
    expect(launcher.finished()).toEqual([]);
    await vi.waitFor(() => expect(events("respawn_after_restart_complete")).toHaveLength(1));
    expect(isAlive(before)).toBe(false);
    expect(isAlive(pidOf("a"))).toBe(true);
    expect(agent).toMatchObject({ state: "running", pending_command_seq: 0 });
    await vi.waitFor(() => expect(launcher.isComing("a")).toBe(false));
  });

  it("gives up after a while", async () => {
    const { fleet, launcher, config, events } = setUp({}, {}, { restartMs: 20 });
    fleet.agents.set("a", newAgent("a", { state: "running", config }));
    launcher.restart(fleet.agents.get("a") as never);
    await vi.waitFor(() => expect(events("respawn_after_restart_exit_timeout")).toHaveLength(1));
    expect(fleet.processes.size).toBe(0);
  });

  it("says when it cannot", async () => {
    const { fleet, launcher, events } = setUp();
    fleet.agents.set("a", newAgent("a", { state: "stopped", config: "/none.yaml" }));
    launcher.restart(fleet.agents.get("a") as never);
    await vi.waitFor(() => expect(events("respawn_after_restart_failed")).toMatchObject([{ agent_id: "a" }]));
  });

  it("does nothing without a configuration", () => {
    const { launcher } = setUp();
    launcher.restart(newAgent("a", { state: "stopped" }));
    expect(launcher.isComing("a")).toBe(false);
  });

  it.each([
    ["killed", async (launcher: Launcher) => launcher.kill("a")],
    ["forgotten", async (launcher: Launcher) => launcher.forget("a")],
    ["one of a manager that stops", async (launcher: Launcher) => launcher.close()],
  ])("does not happen to one that was %s meanwhile", async (_, end) => {
    const { fleet, launcher, config } = setUp();
    await launcher.start(config, "a");
    launcher.restart(fleet.agents.get("a") as never);
    await end(launcher);
    await vi.waitFor(() => expect(launcher.isComing("a")).toBe(false));
    expect(fleet.processes.size).toBe(_ === "forgotten" ? 1 : 0);
  });

  it("does not happen when the whole fleet is ended just after its process has", async () => {
    const { fleet, launcher, config } = setUp({}, {}, { restartPollMs: 20 });
    fleet.agents.set("a", newAgent("a", { state: "running", config }));
    const agent = fleet.agents.get("a") as ReturnType<typeof newAgent>;
    launcher.restart(agent);
    agent.state = "completed";
    expect(await launcher.killAll()).toEqual({ killed: [], count: 0 });
    await new Promise((resolve) => setTimeout(resolve, 40));
    expect(states(fleet)).toEqual({ a: "completed" });
    expect(launcher.isComing("a")).toBe(false);
  });

  it("does not happen to one that is killed while its last process ends", async () => {
    const { directory, fleet, launcher, config } = setUp({
      spawnCommand: shell('trap "sleep 0.2; exit 0" TERM; echo ready; while :; do sleep 0.02; done'),
    });
    await launcher.start(config, "a");
    await readOnce(join(directory, "logs", "a.log"), "ready");
    const agent = fleet.agents.get("a") as ReturnType<typeof newAgent>;
    agent.state = "completed";
    launcher.restart(agent);
    await vi.waitFor(() => expect(fleet.processes.get("a")?.isStopping).toBe(true));
    await launcher.kill("a");
    await settled();
    expect(states(fleet)).toEqual({ a: "stopped" });
    expect(fleet.processes.size).toBe(0);
  });

  it("is not kept from it by a wait that is over", async () => {
    const { fleet, launcher, config } = setUp({}, {}, { restartPollMs: 30 });
    fleet.agents.set("a", newAgent("a", { state: "running", config }));
    const agent = fleet.agents.get("a") as ReturnType<typeof newAgent>;
    launcher.restart(agent);
    await launcher.kill("a");
    agent.state = "running";
    launcher.restart(agent);
    await new Promise((resolve) => setTimeout(resolve, 45));
    expect(launcher.isComing("a")).toBe(true);
    agent.state = "stopped";
    await vi.waitFor(() => expect(states(fleet)).toEqual({ a: "running" }));
  });
});

describe("the whole fleet", () => {
  it("is ended, and does not come back", async () => {
    const { fleet, launcher, config } = setUp();
    launcher.setDesired(2);
    await Promise.all([launcher.start(config, "a"), launcher.start(config, "b")]);
    fleet.agents.set("c", newAgent("c", { state: "completed" }));
    expect(await launcher.killAll()).toEqual({ killed: ["a", "b"], count: 2 });
    expect(states(fleet)).toEqual({ a: "stopped", b: "stopped", c: "completed" });
    expect(fleet).toMatchObject({ desiredAgents: 0, processes: new Map() });
  });

  it("is forgotten", async () => {
    const { fleet, launcher, config, pidOf } = setUp();
    await launcher.start(config, "a");
    const pid = pidOf("a");
    fleet.agents.set("b", newAgent("b", { state: "queued" }));
    expect(await launcher.clear()).toEqual({ cleared: 2 });
    expect([fleet.agents.size, isAlive(pid)]).toEqual([0, false]);
  });

  it("is rid of those that have finished, and of what they left running", async () => {
    const { fleet, launcher, config, pidOf } = setUp();
    await Promise.all([launcher.start(config, "a"), launcher.start(config, "b")]);
    const pid = pidOf("a");
    Object.assign(fleet.agents.get("a") as object, { state: "completed" });
    expect(await launcher.prune()).toEqual({ pruned: 1, remaining: 1 });
    expect(states(fleet)).toEqual({ b: "running" });
    expect(isAlive(pid)).toBe(false);
  });

  it("starts nothing once the manager stops, and keeps the size it is to have", async () => {
    const { policy, release } = held();
    const { fleet, launcher, config } = setUp({ policy });
    launcher.setDesired(3);
    const starting = launcher.start(config, "a");
    const closing = launcher.close();
    release(true);
    await expect(starting).rejects.toThrow("Manager is shutting down");
    await closing;
    await expect(launcher.start(config, "b")).rejects.toThrow("Manager is shutting down");
    expect(fleet).toMatchObject({ desiredAgents: 3, processes: new Map(), agents: new Map() });
  });
});
