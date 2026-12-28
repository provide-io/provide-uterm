//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { chmodSync, existsSync, readFileSync, statSync, truncateSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { loadSpec } from "../testing/golden.ts";
import { placedIn, scratch } from "../testing/manager.ts";
import { recording } from "../testing/recording-logger.ts";
import { settled } from "../testing/socket-harness.ts";
import { newAgent } from "./agent.ts";
import { type ManagerConfig, managerConfig } from "./config.ts";
import { Fleet } from "./fleet.ts";
import type { ManagerOptions } from "./plugins.ts";

type Options = Omit<ManagerOptions, "logger" | "now">;

/** A fleet at a time that can be changed, with agents in `states`. */
function setUp(states: Record<string, string> = {}, options: Options = {}, more: Partial<ManagerConfig> = {}) {
  const clock = { now: 1000 };
  const { logger, events } = recording();
  const directory = scratch();
  const config = managerConfig({ ...placedIn(directory), ...more });
  const fleet = new Fleet(config, { logger, now: () => clock.now, env: {}, ...options });
  for (const [id, state] of Object.entries(states)) {
    fleet.agents.set(id, newAgent(id, { state }));
  }
  return { fleet, clock, events, directory };
}

const ONE_OF_EACH = {
  a: "running",
  b: "recovering",
  c: "blocked",
  d: "completed",
  e: "error",
  f: "disconnected",
  g: "stopped",
  h: "queued",
};

describe("the status of the fleet", () => {
  it("counts the agents by what they do", () => {
    const { fleet, clock } = setUp(ONE_OF_EACH);
    clock.now += 5;
    expect(fleet.status()).toEqual({
      total_agents: 8,
      running: 3,
      completed: 1,
      errors: 3,
      stopped: 1,
      uptime_seconds: 5,
      timeseries_file: fleet.samples.getInfo().path,
      timeseries_interval_seconds: 20,
      timeseries_samples: 0,
      swarm_paused: false,
      bust_respawn: false,
      desired_agents: 0,
      agents: [...fleet.agents.values()],
    });
  });

  it("is told to whoever listens, until they do not", async () => {
    const { fleet } = setUp({ a: "running" });
    const heard: string[] = [];
    let isGone = false;
    const enough = fleet.listen(async (status) => void heard.push(status));
    fleet.listen(async () => {
      isGone = true;
      throw new Error("gone");
    });
    fleet.announce();
    await settled();
    expect(heard).toEqual([JSON.stringify(fleet.status())]);
    expect(isGone).toBe(true);
    isGone = false;
    fleet.announce();
    await settled();
    expect(heard).toHaveLength(2);
    expect(isGone).toBe(false);
    enough();
    fleet.announce();
    expect(heard).toHaveLength(2);
  });

  it("says whether there is room, and work", () => {
    const { fleet } = setUp({ a: "stopped" }, {}, { max_agents: 2 });
    expect([fleet.isFull, fleet.isActive]).toEqual([false, false]);
    fleet.agents.set("b", newAgent("b", { state: "queued" }));
    expect([fleet.isFull, fleet.isActive]).toEqual([true, true]);
  });

  it("reads variables without the blanks around them", () => {
    expect(setUp({}, { env: { A: " x " } }).fleet.variable("A")).toBe("x");
    expect(setUp().fleet.variable("A")).toBe("");
    const { fleet } = setUp({}, { env: undefined });
    expect(fleet.variable("PATH")).toBe(process.env.PATH);
  });
});

describe("pausing the swarm", () => {
  it("pauses those at work, and has all go on", () => {
    const { fleet } = setUp(ONE_OF_EACH);
    (fleet.agents.get("g") as { paused: boolean }).paused = true;
    expect(fleet.pause()).toEqual({ paused: true, affected: 4 });
    expect(fleet.paused).toBe(true);
    expect([...fleet.agents.values()].filter(({ paused }) => paused).map(({ agent_id: id }) => id)).toEqual([
      "a",
      "b",
      "c",
      "g",
    ]);
    expect(fleet.resume()).toEqual({ paused: false, resumed: 4 });
    expect(fleet.paused).toBe(false);
    expect([...fleet.agents.values()].some(({ paused }) => paused)).toBe(false);
  });
});

describe("the samples of the fleet", () => {
  it("are of how many there are of each", () => {
    const { fleet } = setUp(ONE_OF_EACH);
    fleet.sample("startup");
    expect(fleet.samples.getRecent(5)).toEqual([
      {
        ts: 1000,
        reason: "startup",
        total_agents: 8,
        running: 3,
        completed: 1,
        errors: 3,
        stopped: 1,
        uptime_seconds: 0,
      },
    ]);
    expect(fleet.samples.getInfo().samples).toBe(1);
    expect(fleet.summary(5)).toEqual({ window_minutes: 5, rows: 0, error: "no timeseries plugin configured" });
  });

  it("are what a game makes of them", () => {
    const timeseries: ManagerOptions["timeseries"] = {
      row: ({ total_agents: total }, reason) => ({ total, reason }),
      summary: (samples, minutes) => ({ minutes, count: samples.getRecent(9).length }),
    };
    const { fleet } = setUp({ a: "running" }, { timeseries });
    fleet.sample("x");
    expect(fleet.samples.getRecent(5)).toEqual([{ total: 1, reason: "x" }]);
    expect(fleet.summary(3)).toEqual({ minutes: 3, count: 1 });
  });
});

describe("the fleet on disk", () => {
  it("writes a private file without touching neighboring temporary files", () => {
    const row = loadSpec<{ name: string; neighbors: string[]; content: string; mode: string }>("manager_state.json");
    const directory = scratch();
    const state_file = join(directory, row.name);
    const { fleet } = setUp({}, {}, { state_file });
    const neighbors = row.neighbors.map((name) => join(directory, name));
    for (const name of neighbors) writeFileSync(name, row.content);
    fleet.save();
    fleet.save();
    expect(statSync(state_file).mode & 0o777).toBe(Number.parseInt(row.mode, 8));
    for (const name of neighbors) expect(readFileSync(name, "utf8")).toBe(row.content);
  });

  it("is as it was, but that nobody is at work", () => {
    const directory = scratch();
    const state_file = join(directory, "state", "fleet.json");
    const { fleet } = setUp(ONE_OF_EACH, {}, { state_file });
    Object.assign(fleet, { desiredAgents: 4, paused: true, bustRespawn: true });
    Object.assign(fleet.agents.get("a") as object, { config: "c.yaml", level: 3 });
    fleet.save();
    expect(statSync(state_file).mode & 0o777).toBe(0o600);
    expect(JSON.parse(readFileSync(state_file, "utf8"))).toMatchObject({ timestamp: 1000, desired_agents: 4 });

    const { fleet: next, events } = setUp({}, {}, { state_file, max_agents: 3 });
    chmodSync(state_file, 0o644);
    next.restore();
    expect(statSync(state_file).mode & 0o777).toBe(0o600);
    expect(next).toMatchObject({ desiredAgents: 3, paused: true, bustRespawn: true });
    expect(Object.fromEntries([...next.agents].map(([id, { state }]) => [id, state]))).toEqual({
      a: "stopped",
      b: "stopped",
      c: "blocked",
      d: "completed",
      e: "error",
      f: "stopped",
      g: "stopped",
      h: "stopped",
    });
    expect(next.agents.get("a")).toMatchObject({ config: "c.yaml", level: 3 });
    expect(events("agents_loaded_from_state")).toEqual([{ count: 8, desired_agents: 3, swarm_paused: true }]);
  });

  it("is written nowhere without a place for it", () => {
    const { fleet, events } = setUp({ a: "running" });
    fleet.save();
    fleet.restore();
    expect(events("state_save_failed")).toEqual([]);
    expect(events("agents_loaded_from_state")).toEqual([]);
  });

  it("may not be there yet, and may not be written", () => {
    const directory = scratch();
    const { fleet, events } = setUp({}, {}, { state_file: join(directory, "none.json") });
    fleet.restore();
    expect(events("state_load_failed")).toEqual([]);
    writeFileSync(join(directory, "file"), "");
    const { fleet: other, events: said } = setUp({}, {}, { state_file: join(directory, "file", "below.json") });
    other.save();
    expect(said("state_save_failed")).toEqual([{ error: expect.stringMatching(/^(ENOTDIR|Error)$/) }]);
    expect(existsSync(join(directory, "none.json"))).toBe(false);
  });

  it.each([
    ["no JSON", "{"],
    ["no object", "null"],
  ])("is left alone when it is %s", (_, text) => {
    const state_file = join(scratch(), "fleet.json");
    writeFileSync(state_file, text);
    const { fleet, events } = setUp({}, {}, { state_file });
    fleet.restore();
    expect(events("state_load_failed")).toHaveLength(1);
    expect(fleet.agents.size).toBe(0);
  });

  it("is not read when it is too large", () => {
    const state_file = join(scratch(), "fleet.json");
    writeFileSync(state_file, "{}");
    truncateSync(state_file, 64 * 1024 * 1024 + 1);
    const { fleet, events } = setUp({}, {}, { state_file });
    fleet.restore();
    expect(events("state_load_failed")).toMatchObject([{ error: "Error" }]);
  });

  it("goes without what cannot be read of it", () => {
    const state_file = join(scratch(), "fleet.json");
    const agents = { a: { state: 3 }, b: "text", c: { agent_id: "other", pid: "7" } };
    writeFileSync(state_file, JSON.stringify({ desired_agents: "many", swarm_paused: "no", agents }));
    const { fleet, events } = setUp({}, {}, { state_file });
    fleet.restore();
    expect(fleet).toMatchObject({ desiredAgents: 0, paused: false, bustRespawn: false });
    expect([...fleet.agents]).toEqual([["c", newAgent("c", { state: "stopped", pid: 7 })]]);
    expect(events("agent_state_load_skipped")).toMatchObject([{ agent_id: "a" }, { agent_id: "b" }]);
    for (const [document, desired] of [
      [{ agents: [] }, 0],
      [{ desired_agents: -4 }, 0],
      [{ desired_agents: 2.7 }, 2],
    ] as const) {
      writeFileSync(state_file, JSON.stringify(document));
      const { fleet: other } = setUp({}, {}, { state_file });
      other.restore();
      expect(other.desiredAgents).toBe(desired);
      expect(other.agents.size).toBe(0);
    }
  });
});
