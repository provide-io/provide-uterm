//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it, vi } from "vitest";
import { managed } from "../testing/managed.ts";
import { configIn } from "../testing/manager.ts";
import { type AgentStatus, newAgent } from "./agent.ts";
import type { LocalAgents, ManagerOptions } from "./plugins.ts";

type Fields = Partial<AgentStatus>;

/** A manager at a time that can be changed, which knows `agents`. */
function setUp(agents: Record<string, Fields> = {}, options: ManagerOptions = {}, config = {}) {
  const clock = { now: 1000 };
  const made = managed({ config, options: { now: () => clock.now, ...options } });
  const { fleet, launcher } = made.app.manager;
  for (const [id, fields] of Object.entries(agents)) {
    fleet.agents.set(id, newAgent(id, { state: "running", ...fields }));
  }
  return { ...made, clock, fleet, launcher, agent: (id: string) => fleet.agents.get(id) as AgentStatus };
}

describe("the list of agents", () => {
  const AGENTS = {
    a: { last_update_time: 5 },
    b: { last_update_time: 5, session_id: "s", config: "mcp://x" },
    a0: { last_update_time: 5 },
    c: { last_update_time: 9, state: "queued", config: "mcp://x" },
    d: { last_update_time: 1, session_id: "s", config: "c.yaml" },
    e: { last_update_time: 0, session_id: "s" },
  };

  it.each([
    ["", ["c", "b", "a0", "a", "d", "e"]],
    ["?state=running", ["b", "a0", "a", "d", "e"]],
    ["?state=", []],
    ["?interactive_only=true", ["b"]],
    ["?interactive_only=1&state=queued", []],
    ["?interactive_only=no", ["c", "b", "a0", "a", "d", "e"]],
  ])("%s has the last heard of first", async (query, ids) => {
    const { data } = await setUp(AGENTS).ask("GET", `/agents${query}`);
    const { total, agents } = data as { total: number; agents: (AgentStatus & { interactive: boolean })[] };
    expect([total, agents.map(({ agent_id: id }) => id)]).toEqual([ids.length, ids]);
    expect(agents.every(({ agent_id: id, interactive }) => interactive === (id === "b"))).toBe(true);
  });

  it("does not guess what is asked for", async () => {
    expect(await setUp().ask("GET", "/agents?interactive_only=perhaps")).toEqual({
      status: 422,
      data: {
        detail: [
          {
            type: "bool_parsing",
            loc: ["query", "interactive_only"],
            msg: "Input should be a valid boolean, unable to interpret input",
            input: "perhaps",
          },
        ],
      },
    });
  });
});

describe("an agent nobody knows", () => {
  it.each([
    ["DELETE", ""],
    ["GET", "/status"],
    ["GET", "/details"],
    ["POST", "/pause"],
    ["POST", "/restart"],
    ["POST", "/set-goal?goal=x"],
  ] as const)("is not found: %s %s", async (method, action) => {
    expect(await setUp().ask(method, `/agent/x${action}`)).toEqual({
      status: 404,
      data: { error: "Agent x not found" },
    });
  });

  it("has no events", async () => {
    expect((await setUp().ask("GET", "/agent/x/events")).data).toEqual({ error: "Agent x not found", events: [] });
  });
});

describe("what a worker says of itself when it registers", () => {
  it("makes it known", async () => {
    const { ask, agent, clock } = setUp();
    expect(await ask("POST", "/agent/a/register", { state: "running", pid: "7", level: 3 })).toEqual({
      status: 200,
      data: { ok: true, created: true },
    });
    expect(agent("a")).toEqual(
      newAgent("a", { state: "running", pid: 7, level: 3, session_id: "a", last_update_time: 1000 }),
    );
    clock.now = 2000;
    expect((await ask("POST", "/agent/a/register", { session_id: "s", agent_id: "b", name: "x" })).data).toEqual({
      ok: true,
      created: false,
    });
    expect(agent("a")).toMatchObject({
      agent_id: "a",
      session_id: "s",
      pid: 7,
      level: 3,
      name: "x",
      last_update_time: 2000,
    });
    await ask("POST", "/agent/a/register", { session_id: "" });
    expect(agent("a").session_id).toBe("s");
  });

  it("is nothing only an operator decides", async () => {
    const { ask, agent } = setUp({ a: { config: "c.yaml" } });
    expect(await ask("POST", "/agent/a/register", { paused: false, config: null, state: "x" })).toEqual({
      status: 422,
      data: { error: "register may not set operator-authority fields: ['config', 'paused']" },
    });
    expect(agent("a")).toMatchObject({ config: "c.yaml", state: "running" });
  });

  it("has to make sense, and to fit", async () => {
    const { ask, fleet } = setUp();
    expect(await ask("POST", "/agent/a/register", { pid: "x" })).toMatchObject({
      status: 422,
      data: { error: "invalid agent status", detail: [{ type: "int_parsing", loc: ["pid"] }] },
    });
    expect((await ask("POST", "/agent/a/register", [] as never)).status).toBe(422);
    expect((await ask("POST", "/agent/a%2Fb/register", {})).status).toBe(422);
    const half = "x".repeat(600 * 1024);
    expect((await ask("POST", "/agent/a/register", { one: half })).status).toBe(200);
    expect(await ask("POST", "/agent/a/register", { two: half })).toEqual({
      status: 422,
      data: { error: "agent status is too large" },
    });
    expect(fleet.agents.get("a")).not.toHaveProperty("two");
  });

  it("has room for a mebibyte, and for no more", async () => {
    const { ask, agent } = setUp();
    const register = async (filler: string) => (await ask("POST", "/agent/a/register", { filler })).status;
    await register("");
    const room = 1024 * 1024 - JSON.stringify(agent("a")).length;
    expect([await register("x".repeat(room + 1)), await register("x".repeat(room))]).toEqual([422, 200]);
  });

  it("needs room for one more", async () => {
    const { ask } = setUp({ a: {} }, {}, { max_agents: 1 });
    const full = { status: 429, data: { error: "Max agents (1) reached" } };
    expect(await ask("POST", "/agent/b/register", {})).toEqual(full);
    expect(await ask("POST", "/agent/b/status", {})).toEqual(full);
    expect((await ask("POST", "/agent/a/register", {})).status).toBe(200);
    expect((await ask("POST", "/agent/a/status", {})).status).toBe(200);
  });
});

describe("a worker's report", () => {
  it("makes it known, and says how it is", async () => {
    const { ask, agent, clock } = setUp();
    expect(await ask("POST", "/agent/a/status", {})).toEqual({ status: 200, data: { ok: true, paused: false } });
    expect(agent("a")).toEqual(newAgent("a", { pid: 0, state: "running", started_at: 1000, last_update_time: 1000 }));
    clock.now = 1010;
    const report = {
      pid: 9,
      state: "blocked",
      started_at: "3",
      stopped_at: 4,
      last_action: "jump",
      last_action_time: 5,
      error_type: "T",
      error_timestamp: 6,
      recent_actions: [{ action: "jump" }],
      error_message: "m",
      exit_reason: "r",
      paused: true,
      config: "evil.yaml",
      level: 3,
    };
    await ask("POST", "/agent/a/status", report);
    expect(agent("a")).toEqual(
      newAgent("a", {
        pid: 9,
        state: "blocked",
        started_at: 3,
        stopped_at: 4,
        last_action: "jump",
        last_action_time: 5,
        error_type: "T",
        error_timestamp: 6,
        recent_actions: [{ action: "jump" }],
        error_message: "m",
        exit_reason: "r",
        last_update_time: 1010,
      }),
    );
    // What it leaves out, or says is nothing, stays as it was.
    await ask("POST", "/agent/a/status", { state: null, pid: 0, recent_actions: null });
    expect(agent("a")).toMatchObject({ pid: 9, state: "blocked", recent_actions: [{}], last_action: "jump" });
    await ask("POST", "/agent/a/status", { pid: 2 ** 31 });
    await ask("POST", "/agent/a/status", { pid: -5 });
    expect(agent("a").pid).toBe(9);
    await ask("POST", "/agent/a/status", { pid: 2 ** 31 - 1, stopped_at: null });
    expect(agent("a")).toMatchObject({ pid: 2 ** 31 - 1, stopped_at: null });
  });

  it("is given to what a game has for it", async () => {
    const { ask, agent } = setUp(
      {},
      {
        applyReport: (one, report) => {
          one.level = report.level;
        },
      },
    );
    await ask("POST", "/agent/a/status", { level: 3 });
    expect(agent("a").level).toBe(3);
  });

  it("counts only when it is newer than the last", async () => {
    const { ask, agent, clock } = setUp({ a: { status_reported_at: null } });
    await ask("POST", "/agent/a/status", { reported_at: 50, state: "one" });
    clock.now = 1010;
    expect((await ask("POST", "/agent/a/status", { reported_at: 49, state: "two" })).data).toEqual({
      ok: true,
      ignored: "stale_report",
    });
    expect(agent("a")).toMatchObject({ state: "one", status_reported_at: 50, last_update_time: 1000 });
    await ask("POST", "/agent/a/status", { reported_at: 50, state: "three" });
    expect(agent("a").state).toBe("three");
    await ask("POST", "/agent/a/status", { reported_at: 0, state: "four" });
    expect(agent("a")).toMatchObject({ state: "four", status_reported_at: 50 });
  });

  it("is refused as the reference's framework would", async () => {
    const { ask, fleet } = setUp();
    expect(await ask("POST", "/agent/a/status", { recent_actions: [3], pid: [] })).toMatchObject({
      status: 422,
      data: {
        detail: [
          { type: "int_type", loc: ["body", "pid"], input: [] },
          { type: "dict_type", loc: ["body", "recent_actions", 0], input: 3 },
        ],
      },
    });
    expect((await ask("POST", "/agent/a%20b/status", {})).status).toBe(422);
    expect((await ask("POST", "/agent/a/status", [] as never)).status).toBe(422);
    expect(fleet.agents.size).toBe(0);
  });

  it("is answered with what the operator wants of it", async () => {
    const { ask, agent, fleet } = setUp({ a: {} });
    expect((await ask("POST", "/agent/a/pause")).data).toEqual({
      agent_id: "a",
      action: "pause",
      source: "worker_queue",
      applied: false,
      queued: true,
      result: { paused: true, queued_command: { seq: 1, type: "pause", payload: {}, replaces: null } },
      state: "running",
    });
    const manager_command = { seq: 1, type: "pause", payload: {} };
    expect((await ask("POST", "/agent/a/status", {})).data).toEqual({ ok: true, paused: true, manager_command });
    // It has it, and says so in a report that comes too late to say anything else.
    agent("a").status_reported_at = 50;
    await ask("POST", "/agent/a/status", { last_manager_command_seq: 1, reported_at: 1 });
    expect(agent("a").manager_command_history).toMatchObject([{ status: "acknowledged" }]);
    expect((await ask("POST", "/agent/a/resume")).data).toMatchObject({ result: { paused: false } });
    fleet.paused = true;
    expect((await ask("POST", "/agent/a/status", { last_manager_command_seq: 2 })).data).toEqual({
      ok: true,
      paused: true,
    });
  });
});

describe("what a worker is told", () => {
  it("is a goal, or what to do for a while", async () => {
    const { ask } = setUp({ a: {} });
    expect((await ask("POST", "/agent/a/set-goal?goal=win")).data).toMatchObject({
      action: "set_goal",
      result: { goal: "win", queued_command: { type: "set_goal", payload: { goal: "win" } } },
    });
    expect(await ask("POST", "/agent/a/set-goal")).toMatchObject({
      status: 422,
      data: { detail: [{ type: "missing", loc: ["query", "goal"] }] },
    });
    expect((await ask("POST", "/agent/a/set-directive", { directive: "hide", turns: "3" })).data).toMatchObject({
      result: {
        directive: "hide",
        turns: 3,
        queued_command: { payload: { directive: "hide", turns: 3 }, replaces: 1 },
      },
    });
    expect((await ask("POST", "/agent/a/set-directive", {})).data).toMatchObject({
      result: { directive: "", turns: 0 },
    });
    expect((await ask("POST", "/agent/a/set-directive", { turns: "x" })).status).toBe(422);
    expect((await ask("POST", "/agent/a/set-directive", [] as never)).status).toBe(422);
  });

  it("can be taken back", async () => {
    const { ask } = setUp({ a: {} });
    expect((await ask("POST", "/agent/a/cancel-command")).data).toMatchObject({
      source: "manager",
      applied: false,
      queued: false,
      result: { cancelled: false, reason: "no_pending_command" },
    });
    await ask("POST", "/agent/a/set-goal?goal=win");
    expect((await ask("POST", "/agent/a/cancel-command")).data).toMatchObject({
      applied: true,
      result: {
        cancelled: true,
        cancelled_command: { seq: 1, type: "set_goal", cancelled_reason: "operator_cancelled" },
      },
    });
  });

  it("may be to start again, which is seen to", async () => {
    const { ask, agent, launcher, directory, events } = setUp({ a: { paused: true } });
    agent("a").config = configIn(directory);
    expect((await ask("POST", "/agent/a/restart")).data).toMatchObject({
      action: "restart",
      result: { queued_command: { type: "restart" } },
    });
    expect([agent("a").paused, launcher.isComing("a")]).toEqual([false, true]);
    agent("a").state = "stopped";
    await vi.waitFor(() => expect(events("respawn_after_restart_complete")).toHaveLength(1));
  });
});

describe("whoever watches the fleet", () => {
  const localAgents: LocalAgents = {
    resolve: ({ agent_id: id }) => (id === "here" ? "the agent" : undefined),
    dispatch: async () => ({}),
    details: () => ({}),
  };

  it("hears of what a worker says, and of what an operator does", async () => {
    const { ask, fleet } = setUp({ here: {}, there: {} }, { localAgents });
    let heard = 0;
    fleet.listen(async () => {
      heard += 1;
    });
    const steps = [
      ["POST", "/agent/there/register"],
      ["POST", "/agent/there/status"],
      ["POST", "/agent/there/pause"],
      ["POST", "/agent/there/cancel-command"],
      ["POST", "/agent/here/pause"],
      ["DELETE", "/agent/here"],
    ] as const;
    for (const [index, [method, path]] of steps.entries()) {
      expect((await ask(method, path, method === "POST" ? {} : undefined)).status).toBe(200);
      expect(heard, path).toBe(index + 1);
    }
    // Nothing came of these.
    await ask("POST", "/agent/there/cancel-command");
    await ask("GET", "/agent/there/status");
    expect(heard).toBe(steps.length);
  });
});

describe("removing an agent", () => {
  it("ends one that runs, and has the fleet be smaller", async () => {
    const { ask, agent, fleet, launcher, directory } = setUp();
    await launcher.start(configIn(directory), "a");
    fleet.desiredAgents = 1;
    const removed = (result: Record<string, unknown>) => ({
      agent_id: "a",
      action: "remove",
      source: "manager",
      applied: true,
      queued: false,
      result,
      state: "removed",
    });
    expect((await ask("DELETE", "/agent/a")).data).toEqual(removed({ killed: "a", desired_agents: 0 }));
    expect(agent("a").state).toBe("stopped");
    fleet.desiredAgents = 1;
    expect((await ask("DELETE", "/agent/a")).data).toEqual(removed({ removed: "a", desired_agents: 1 }));
    expect(fleet.agents.size).toBe(0);
  });

  it("ends what goes on under one that says it has finished, or is about to come back", async () => {
    const { ask, agent, fleet, launcher, directory } = setUp();
    const config = configIn(directory);
    await launcher.start(config, "a");
    agent("a").state = "completed";
    expect((await ask("DELETE", "/agent/a")).data).toMatchObject({ result: { removed: "a" } });
    expect(fleet.processes.size).toBe(0);
    fleet.agents.set("b", newAgent("b", { state: "running", config }));
    await ask("POST", "/agent/b/restart");
    expect((await ask("DELETE", "/agent/b")).data).toMatchObject({ result: { killed: "b" } });
    expect(launcher.isComing("b")).toBe(false);
  });
});

describe("what is shown of an agent", () => {
  it("is all there is, or what a game makes of it", async () => {
    const { ask, agent } = setUp({ a: { level: 3 } });
    expect((await ask("GET", "/agent/a/status")).data).toEqual(agent("a"));
    expect((await ask("GET", "/agent/a/details")).data).toEqual(agent("a"));
  });

  it("is what happened to it, the last first", async () => {
    const { ask, agent } = setUp({
      a: {
        last_update_time: 90,
        recent_actions: [{ time: 10, action: "jump", sector: 4, result: "ok", details: "far" }, { time: "soon" }],
        error_timestamp: 20,
        error_type: "T",
        error_message: "m",
      },
    });
    expect((await ask("GET", "/agent/a/events")).data).toEqual({
      agent_id: "a",
      state: "running",
      events: [
        { timestamp: 20, type: "error", error_type: "T", error_message: "m", state: "running" },
        { timestamp: 10, type: "action", action: "jump", sector: 4, result: "ok", details: "far" },
        { timestamp: 0, type: "action", action: "UNKNOWN", sector: null, result: null, details: null },
      ],
    });
    Object.assign(agent("a"), { recent_actions: [], error_timestamp: null });
    expect((await ask("GET", "/agent/a/events")).data).toMatchObject({
      events: [{ timestamp: 90, type: "status_update", state: "running" }],
    });
    agent("a").last_update_time = 0;
    expect((await ask("GET", "/agent/a/events")).data).toMatchObject({ events: [] });
    agent("a").recent_actions = Array.from({ length: 60 }, (_, time) => ({ time }));
    const { data } = await ask("GET", "/agent/a/events");
    expect((data as { events: unknown[] }).events).toHaveLength(50);
  });

  it("is what is kept of it from one session to the next, if somebody keeps it", async () => {
    const path = "/agent/a/session-data";
    expect(await setUp().ask("GET", path)).toEqual({ status: 503, data: { error: "Identity store not configured" } });
    const loadIdentity = vi.fn((id: string) => (id === "a" ? { name: "Ann" } : undefined));
    const { ask } = setUp({}, { loadIdentity });
    expect(await ask("GET", path)).toEqual({ status: 200, data: { name: "Ann" } });
    expect(await ask("GET", "/agent/b/session-data")).toEqual({
      status: 404,
      data: { error: "No persisted session data for b" },
    });
    loadIdentity.mockClear();
    expect((await ask("GET", "/agent/..%2Fa/session-data")).status).toBe(422);
    expect(loadIdentity).not.toHaveBeenCalled();
  });
});

describe("an agent that runs in this very process", () => {
  const dispatch = vi.fn(async (_agent: unknown, command: string): Promise<Record<string, unknown>> => {
    return command === "set_goal" ? { error: "no such goal" } : { done: command };
  });
  const localAgents: LocalAgents = {
    resolve: ({ agent_id: id }) => (id === "here" ? "the agent" : undefined),
    dispatch,
    details: ({ agent_id: id }, agent) => ({ id, agent: agent ?? null }),
    describe: (agent) => (agent === undefined ? undefined : { can: ["jump"] }),
  };

  it("is told at once", async () => {
    const { ask, agent, launcher, directory } = setUp({ here: { state: "stopped" }, there: {} }, { localAgents });
    agent("here").config = configIn(directory);
    expect((await ask("POST", "/agent/here/set-directive", { directive: "hide" })).data).toEqual({
      agent_id: "here",
      action: "set_directive",
      source: "local_runtime",
      applied: true,
      queued: false,
      result: { directive: "hide", turns: 0, done: "set_directive" },
      state: "stopped",
    });
    expect(dispatch).toHaveBeenLastCalledWith("the agent", "set_directive", { directive: "hide", turns: 0 });
    expect(await ask("POST", "/agent/here/set-goal?goal=x")).toEqual({ status: 400, data: { error: "no such goal" } });
    expect((await ask("POST", "/agent/here/restart")).data).toMatchObject({ applied: true, state: "running" });
    expect([agent("here").state, launcher.isComing("here")]).toEqual(["running", false]);
    expect((await ask("POST", "/agent/there/pause")).data).toMatchObject({ source: "worker_queue" });
  });

  it("is shown with what it can do", async () => {
    const { ask, agent } = setUp({ here: {}, there: {} }, { localAgents });
    expect((await ask("GET", "/agent/here/status")).data).toEqual({
      ...agent("here"),
      local_runtime: { can: ["jump"] },
    });
    expect((await ask("GET", "/agent/there/status")).data).toEqual(agent("there"));
    expect((await ask("GET", "/agent/here/details")).data).toEqual({ id: "here", agent: "the agent" });
    expect((await ask("GET", "/agent/there/details")).data).toEqual({ id: "there", agent: null });
    const { describe: _, ...plain } = localAgents;
    const { ask: other, agent: one } = setUp({ here: {} }, { localAgents: plain });
    expect((await other("GET", "/agent/here/status")).data).toEqual(one("here"));
  });
});
