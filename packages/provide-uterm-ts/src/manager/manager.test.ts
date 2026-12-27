//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { configIn, IDLE, placedIn, scratch } from "../testing/manager.ts";
import { recording } from "../testing/recording-logger.ts";
import { newAgent } from "./agent.ts";
import { type ManagerConfig, managerConfig } from "./config.ts";
import { AgentManager } from "./manager.ts";
import type { ManagerOptions } from "./plugins.ts";

function setUp(more: Partial<ManagerConfig> = {}, options: ManagerOptions = {}) {
  const directory = scratch();
  const { logger, events } = recording();
  const manager = new AgentManager(managerConfig({ ...placedIn(directory), ...more }), {
    logger,
    env: { PATH: process.env.PATH },
    workers: { default: { module: "worker.mjs" } },
    spawnCommand: IDLE,
    ...options,
  });
  onTestFinished(() => manager.launcher.close());
  return { directory, manager, fleet: manager.fleet, events, config: configIn(directory) };
}

describe("a manager", () => {
  it("looks after its fleet, and writes it down when it stops", async () => {
    const state_file = join(scratch(), "fleet.json");
    const { manager, fleet, config } = setUp({
      state_file,
      health_check_interval_s: 0,
      timeseries_interval_s: 0,
      save_interval_s: 0.1,
    });
    fleet.desiredAgents = 1;
    manager.launcher.lastConfig = config;
    const stop = manager.start();
    const everythingWasDone = () => {
      expect(fleet.agents.get("agent_000")).toMatchObject({ state: "running" });
      expect(JSON.parse(readFileSync(state_file, "utf8")).agents).toHaveProperty("agent_000");
      expect(fleet.samples.getRecent(9).map(({ reason }) => reason)).toEqual(
        expect.arrayContaining(["startup", "interval"]),
      );
    };
    // A second is the least there is from one sample to the next.
    await vi.waitFor(everythingWasDone, { timeout: 10_000 });
    await stop();
    expect(fleet.processes.size).toBe(0);
    const { desired_agents, agents } = JSON.parse(readFileSync(state_file, "utf8"));
    expect([desired_agents, agents.agent_000.state]).toEqual([1, "stopped"]);
    const { samples } = fleet.samples.getInfo();
    await new Promise((resolve) => setTimeout(resolve, 150));
    expect(fleet.samples.getInfo().samples).toBe(samples);
  });

  it("goes on after a round that fails, and waits for the one it is in when it stops", async () => {
    const { manager, fleet, events } = setUp({ health_check_interval_s: 0 });
    let rounds = 0;
    let isIn = false;
    vi.spyOn(manager, "round").mockImplementation(async () => {
      rounds += 1;
      if (rounds === 1) {
        throw new Error("not this time");
      }
      isIn = true;
      await new Promise((resolve) => setTimeout(resolve, 200));
      isIn = false;
    });
    const stop = manager.start();
    await vi.waitFor(() => expect(isIn).toBe(true), { interval: 5 });
    await stop();
    expect([rounds, isIn]).toEqual([2, false]);
    expect(events("manager_background_failed")).toMatchObject([{ background_task: "monitor" }]);
    expect(fleet.samples.getInfo().samples).toBe(1);
  });

  it("starts agents from the directory its configuration names, or else its environment", () => {
    const { manager, directory, config } = setUp();
    expect(manager.checkedConfigPath(config)).toBe(config);
    const other = join(directory, "other");
    mkdirSync(other);
    const { manager: second } = setUp({ spawn_config_dir: " " }, { env: { UTERM_CONFIG_DIR: other } });
    expect(() => second.checkedConfigPath(config)).toThrow("outside config dir");
    expect(second.checkedConfigPath(join(other, "a.yaml"))).toBe(join(other, "a.yaml"));
  });

  it("asks the webhook of its configuration and not the policy it was given", async () => {
    const policy = vi.fn(async () => true);
    const dialled: string[] = [];
    const { manager, config } = setUp(
      { spawn_policy_webhook_url: "https://policy.example/", egress_proxy_url: "http://proxy.example:3128" },
      {
        policy,
        outbound: {
          resolve: async () => ["93.184.216.34"],
          dial: async (address, port) => {
            dialled.push(`${address}:${port}`);
            throw new Error("nobody there");
          },
        },
      },
    );
    await expect(manager.launcher.start(config, "a")).rejects.toThrow("rejected by policy");
    expect(policy).not.toHaveBeenCalled();
    expect(dialled).toEqual(["93.184.216.34:3128"]);
  });

  it("needs neither a clock nor a log", () => {
    const { manager } = setUp({}, { logger: undefined, now: undefined });
    expect(Math.abs(manager.fleet.now() - Date.now() / 1000)).toBeLessThan(5);
  });
});

describe("the clients of a manager", () => {
  const SOON = { auto_shutdown_enabled: true, auto_shutdown_grace_s: 0.02 };

  /** Whether `idle` is there after a while. */
  async function isIdle({ idle }: AgentManager): Promise<boolean> {
    const later = new Promise<boolean>((resolve) => setTimeout(() => resolve(false), 80));
    return Promise.race([idle.then(() => true), later]);
  }

  it("have it stop when the last of them has gone", async () => {
    const { manager, events } = setUp(SOON);
    const [first, second] = [manager.welcome(), manager.welcome()];
    first();
    expect(await isIdle(manager)).toBe(false);
    second();
    expect(await isIdle(manager)).toBe(true);
    expect(events("mcp_client_registered")).toEqual([{ total: 1 }, { total: 2 }]);
    expect(events("mcp_client_unregistered")).toEqual([{ remaining: 1 }, { remaining: 0 }]);
    expect(events("auto_shutdown_executing")).toHaveLength(1);
  });

  it("do not when another comes, or an agent is at work by then", async () => {
    const { manager, fleet } = setUp(SOON);
    manager.welcome()();
    const goodbye = manager.welcome();
    expect(await isIdle(manager)).toBe(false);
    goodbye();
    fleet.agents.set("a", newAgent("a", { state: "running" }));
    expect(await isIdle(manager)).toBe(false);
  });

  it("do not unless it was told to", async () => {
    const { manager } = setUp({ ...SOON, auto_shutdown_enabled: false });
    manager.welcome()();
    expect(await isIdle(manager)).toBe(false);
  });
});
