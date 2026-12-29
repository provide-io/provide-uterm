//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { managed } from "../testing/managed.ts";
import { configIn } from "../testing/manager.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { newAgent } from "./agent.ts";
import { type AskManager, askOverHttp, callManagerTool, MANAGER_TOOL_NAMES } from "./tools.ts";

/** Somebody who writes down what is asked, and says `answer`. */
function listener(answer: Awaited<ReturnType<AskManager>> = { status: 200, data: {} }) {
  const asked: unknown[][] = [];
  const ask: AskManager = async (...call) => {
    asked.push(call.filter((part) => part !== undefined));
    return answer;
  };
  return { ask, asked };
}

describe("the tools of a manager", () => {
  it("are those of the reference", () => {
    expect(MANAGER_TOOL_NAMES).toEqual([
      "swarm_status",
      "swarm_spawn_batch",
      "swarm_pause",
      "swarm_resume",
      "swarm_kill_all",
      "swarm_clear",
      "swarm_prune",
      "swarm_set_desired",
      "agent_list",
      "agent_status",
      "agent_kill",
      "agent_pause",
      "agent_resume",
      "agent_restart",
      "agent_events",
    ]);
  });

  it.each([
    ["swarm_status", {}, ["GET", "/swarm/status"]],
    [
      "swarm_spawn_batch",
      { config_paths: ["a"] },
      [
        "POST",
        "/swarm/spawn-batch",
        { config_paths: ["a"], group_size: 5, group_delay: 12, name_style: "random", name_base: "" },
      ],
    ],
    ["swarm_pause", {}, ["POST", "/swarm/pause"]],
    ["swarm_resume", {}, ["POST", "/swarm/resume"]],
    ["swarm_kill_all", {}, ["POST", "/swarm/kill-all"]],
    ["swarm_clear", {}, ["POST", "/swarm/clear"]],
    ["swarm_prune", {}, ["POST", "/swarm/prune"]],
    ["swarm_set_desired", { count: 3 }, ["POST", "/swarm/desired", { count: 3 }]],
    ["swarm_set_desired", {}, ["POST", "/swarm/desired", { count: null }]],
    ["agent_list", {}, ["GET", "/agents"]],
    ["agent_list", { state: "a&b" }, ["GET", "/agents?state=a%26b"]],
    ["agent_status", { agent_id: "a" }, ["GET", "/agent/a/status"]],
    ["agent_kill", { agent_id: "a/../b?c" }, ["DELETE", "/agent/a%2F..%2Fb%3Fc"]],
    ["agent_pause", { agent_id: "a" }, ["POST", "/agent/a/pause"]],
    ["agent_resume", { agent_id: "a" }, ["POST", "/agent/a/resume"]],
    ["agent_restart", { agent_id: "a" }, ["POST", "/agent/a/restart"]],
    ["agent_events", { agent_id: "a" }, ["GET", "/agent/a/events"]],
  ])("ask for one thing: %s %j", async (name, args, expected) => {
    const { ask, asked } = listener();
    await callManagerTool(ask, name, args);
    expect(asked).toEqual([expected]);
  });

  it("say why it did not work", async () => {
    const call = (status: number, data: unknown) =>
      callManagerTool(listener({ status, data }).ask, "agent_kill", { agent_id: "a" });
    expect(await call(404, { error: "Agent a not found" })).toEqual({ error: "Agent a not found" });
    expect(await call(422, { detail: [] })).toEqual({ error: "Failed to kill agent" });
    expect(await call(500, "text")).toEqual({ error: "Failed to kill agent" });
    expect(await call(199, {})).toEqual({ error: "Failed to kill agent" });
    expect(await call(299, ["x"])).toEqual({ value: ["x"] });
    const failing = async () => {
      throw new Error("nobody there");
    };
    expect(await callManagerTool(failing, "swarm_pause", {})).toEqual({ error: "nobody there" });
    await expect(callManagerTool(failing, "toString", {})).rejects.toThrow("unknown tool: toString");
  });

  it("leave out what a game adds to each agent, unless it is asked for", async () => {
    const data = { total_agents: 1, agents: [{ agent_id: "a", level: 3, gold: 4 }] };
    const { ask } = listener({ status: 200, data });
    const fields = new Set(["level", "gold"]);
    expect(await callManagerTool(ask, "swarm_status", {}, fields)).toEqual({
      total_agents: 1,
      agents: [{ agent_id: "a" }],
    });
    expect(await callManagerTool(ask, "swarm_status", { include_telemetry: true }, fields)).toEqual(data);
    expect(await callManagerTool(ask, "agent_list", {}, fields)).toEqual(data);
    const { ask: other } = listener({ status: 200, data: { total_agents: 0 } });
    expect(await callManagerTool(other, "swarm_status", {})).toEqual({ total_agents: 0, agents: [] });
  });
});

describe("a manager in this process", () => {
  it("does what its API would", async () => {
    const { app, ask, directory } = managed();
    const { fleet } = app.manager;
    const config = configIn(directory);
    expect(await callManagerTool(ask, "swarm_spawn_batch", { config_paths: [config] })).toMatchObject({
      status: "spawning",
      group_size: 5,
    });
    await vi.waitFor(() => expect(fleet.status().running).toBe(1));
    expect(await callManagerTool(ask, "agent_list", { state: "running" })).toMatchObject({ total: 1 });
    expect(await callManagerTool(ask, "swarm_set_desired", {})).toEqual({ error: "count must be an integer" });
    expect(fleet.desiredAgents).toBe(1);
    expect(await callManagerTool(ask, "swarm_clear", {})).toEqual({ cleared: 1 });
    expect(await callManagerTool(ask, "agent_status", { agent_id: "a" })).toEqual({ error: "Agent a not found" });
  });

  it("is reached by an id whatever is in it, and by nothing else", async () => {
    const { app, ask } = managed();
    const { fleet } = app.manager;
    fleet.agents.set("a", newAgent("a", { state: "running" }));
    for (const agent_id of ["../swarm/kill-all?", "..", ".", "a/pause", ""]) {
      expect(await callManagerTool(ask, "agent_pause", { agent_id }), agent_id).toHaveProperty("error");
    }
    expect(fleet.agents.get("a")).toMatchObject({ paused: false });
  });
});

describe("a manager somewhere else", () => {
  const wire = new OutboundWire(["manager.example"]);
  beforeAll(() => wire.listen());
  afterAll(() => wire.close());
  beforeEach(() => {
    wire.reset();
    clearEgressCache();
  });
  const way = { resolve: async () => ["93.184.216.34"], dial: wire.dialler(false) };
  const baseUrl = "http://manager.example:2272";

  it("is asked with its token, after what comes before the first time", async () => {
    wire.answer = () => ({ status: 201, body: '{"desired_agents": 3}' });
    const onFirstRequest = vi.fn(async () => expect(wire.arrived).toEqual([]));
    const token = "operator"; // pragma: allowlist secret
    const ask = askOverHttp({ baseUrl, token, onFirstRequest, ...way });
    expect(await ask("POST", "/swarm/desired", { count: 3 })).toEqual({ status: 201, data: { desired_agents: 3 } });
    await ask("GET", "/agents?state=x");
    expect(onFirstRequest).toHaveBeenCalledTimes(1);
    expect(wire.arrived).toMatchObject([
      {
        method: "POST",
        target: "/swarm/desired",
        body: '{"count":3}',
        headers: { authorization: "Bearer operator", "content-type": "application/json" },
      },
      { method: "GET", target: "/agents?state=x", body: "", headers: { authorization: "Bearer operator" } },
    ]);
  });

  it("sends its token nowhere else", async () => {
    wire.answer = () => ({
      status: 307,
      headers: { Location: "http://elsewhere.example/" },
      body: '{"moved": "http://elsewhere.example/"}',
    });
    const ask = askOverHttp({ baseUrl, token: "operator", ...way }); // pragma: allowlist secret
    expect(await callManagerTool(ask, "swarm_pause", {})).toEqual({ error: "redirect refused: HTTP 307" });
    expect(wire.arrived).toHaveLength(1);
  });

  it("may have no token, and may not be there", async () => {
    wire.answer = () => ({ body: "{}" });
    const ask = askOverHttp({ baseUrl: "http://u:hunter2@manager.example", ...way }); // pragma: allowlist secret
    await ask("GET", "/health");
    expect(wire.arrived[0]?.headers).not.toHaveProperty("content-type");
    wire.unreachable.add("93.184.216.34");
    const { error } = await callManagerTool(ask, "swarm_pause", {});
    expect(error).toEqual(expect.any(String));
    expect(error).not.toContain("hunter2");
    wire.unreachable.clear();
    wire.answer = () => ({ body: "<html>" });
    expect(await callManagerTool(ask, "swarm_pause", {})).toHaveProperty("error");
  });
});
