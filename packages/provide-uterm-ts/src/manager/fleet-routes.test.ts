//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { managed } from "../testing/managed.ts";
import { configIn } from "../testing/manager.ts";
import { newAgent } from "./agent.ts";
import { SPAWN_FAILED_MESSAGE } from "./fleet-routes.ts";

describe("what is asked of the fleet", () => {
  it("is answered with how it is", async () => {
    const { app, ask } = managed();
    const { fleet } = app.manager;
    fleet.agents.set("a", newAgent("a", { state: "running" }));
    expect(await ask("GET", "/health")).toEqual({ status: 200, data: { status: "ok" } });
    expect((await ask("GET", "/swarm/status")).data).toMatchObject({ total_agents: 1, agents: [{ agent_id: "a" }] });
    fleet.sample("one");
    fleet.sample("two");
    const { data: info } = await ask("GET", "/swarm/timeseries/info");
    expect(info).toMatchObject({ samples: 2 });
    expect((await ask("GET", "/swarm/timeseries/recent?limit=1")).data).toMatchObject({
      rows: [{ reason: "two" }],
      info,
    });
    expect((await ask("GET", "/swarm/timeseries/recent")).data).toMatchObject({ rows: [{}, {}] });
    expect((await ask("GET", "/swarm/timeseries/summary")).data).toMatchObject({ window_minutes: 120 });
    expect((await ask("GET", "/swarm/timeseries/summary?window_minutes=-5")).data).toMatchObject({
      window_minutes: -5,
    });
    expect(await ask("GET", "/swarm/timeseries/recent?limit=x")).toEqual({
      status: 422,
      data: {
        detail: [
          {
            type: "int_parsing",
            loc: ["query", "limit"],
            msg: "Input should be a valid integer, unable to parse string as an integer",
            input: "x",
          },
        ],
      },
    });
  });

  it("may be to pause it, to have it go on, to end it and to forget it", async () => {
    const { app, ask, directory } = managed();
    const { fleet, launcher } = app.manager;
    await launcher.start(configIn(directory), "a");
    expect(await ask("POST", "/swarm/pause")).toEqual({ status: 200, data: { paused: true, affected: 1 } });
    expect(await ask("POST", "/swarm/resume")).toEqual({ status: 200, data: { paused: false, resumed: 1 } });
    expect(await ask("POST", "/swarm/kill-all")).toEqual({ status: 200, data: { killed: ["a"], count: 1 } });
    fleet.agents.set("b", newAgent("b", { state: "running" }));
    expect(await ask("POST", "/swarm/prune")).toEqual({ status: 200, data: { pruned: 1, remaining: 1 } });
    expect(await ask("POST", "/swarm/clear")).toEqual({ status: 200, data: { cleared: 1 } });
  });
});

describe("starting an agent", () => {
  it("does so from the real path of its configuration", async () => {
    const { app, ask, directory } = managed();
    const config = configIn(directory);
    const way = encodeURIComponent(join(directory, "configs", "..", "configs", "agent.yaml"));
    const { status, data } = await ask("POST", `/swarm/spawn?config_path=${way}`);
    const { fleet } = app.manager;
    expect({ status, data }).toEqual({ status: 200, data: { agent_id: "agent_000", pid: expect.any(Number) } });
    expect(fleet.agents.get("agent_000")).toMatchObject({ config, state: "running" });
    expect((await ask("POST", `/swarm/spawn?config_path=${way}&agent_id=mine`)).data).toMatchObject({
      agent_id: "mine",
    });
    expect((await ask("POST", `/swarm/spawn?config_path=${way}&agent_id=`)).data).toMatchObject({
      agent_id: "agent_001",
    });
  });

  it("says no more to whoever asks than that it did not", async () => {
    const { ask, directory, events } = managed();
    const config = encodeURIComponent(configIn(directory));
    const outside = join(directory, "x.yaml");
    writeFileSync(outside, "");
    expect(await ask("POST", "/swarm/spawn")).toEqual({
      status: 422,
      data: { detail: [{ type: "missing", loc: ["query", "config_path"], msg: "Field required", input: null }] },
    });
    expect(await ask("POST", `/swarm/spawn?config_path=${encodeURIComponent(outside)}`)).toEqual({
      status: 400,
      data: { error: "config_path is outside the spawn config dir" },
    });
    expect(events("config_path_rejected")).toContainEqual({ error: "Error" });
    expect(JSON.stringify(events("config_path_rejected"))).not.toContain(directory);
    expect(await ask("POST", `/swarm/spawn?config_path=${config}&agent_id=..%2Fa`)).toEqual({
      status: 400,
      data: { error: SPAWN_FAILED_MESSAGE },
    });
    expect(events("agent_spawn_failed")).toHaveLength(1);
  });

  it("starts none anywhere unless it is told where they are", async () => {
    const { ask, directory } = managed({ config: { spawn_config_dir: "" } });
    const config = encodeURIComponent(configIn(directory));
    expect(await ask("POST", `/swarm/spawn?config_path=${config}`)).toEqual({
      status: 400,
      data: { error: "config dir is not configured; refusing to spawn from an unrestricted path" },
    });
  });
});

describe("starting several", () => {
  it("does so in groups, and has the fleet be of that size", async () => {
    const { app, ask, directory } = managed();
    const config = configIn(directory);
    const asked = { config_paths: [config, config, config], group_size: "2", group_delay: 0.01, name_base: "crew" };
    expect(await ask("POST", "/swarm/spawn-batch", asked)).toEqual({
      status: 200,
      data: {
        status: "spawning",
        total_agents: 3,
        group_size: 2,
        group_delay: 0.01,
        total_groups: 2,
        estimated_time_seconds: 0.01,
        desired_agents: 3,
      },
    });
    const { fleet } = app.manager;
    expect(fleet.desiredAgents).toBe(3);
    await vi.waitFor(() => expect(fleet.status().running).toBe(3));
  });

  it("takes one at a time, twelve seconds apart, unless it is told otherwise", async () => {
    const { ask, directory } = managed();
    const config = configIn(directory);
    expect((await ask("POST", "/swarm/spawn-batch", { config_paths: [config, config] })).data).toMatchObject({
      group_size: 1,
      group_delay: 12,
      total_groups: 2,
      estimated_time_seconds: 12,
    });
  });

  it.each([
    [{}, [["missing", "config_paths"]]],
    [{ config_paths: "a" }, [["list_type", "config_paths"]]],
    [{ config_paths: [] }, [["too_short", "config_paths"]]],
    [{ config_paths: ["a", 1] }, [["string_type", "config_paths", 1]]],
    [
      { config_paths: ["a"], group_size: 0, group_delay: -1, name_style: 1, name_base: null },
      [
        ["greater_than", "group_size"],
        ["greater_than_equal", "group_delay"],
        ["string_type", "name_style"],
        ["string_type", "name_base"],
      ],
    ],
    [
      { config_paths: ["a"], group_size: "x", group_delay: "y" },
      [
        ["int_parsing", "group_size"],
        ["float_parsing", "group_delay"],
      ],
    ],
    [{ config_paths: ["a"], group_size: 1.5 }, [["int_from_float", "group_size"]]],
  ])("does not take %j", async (body, wrong) => {
    const { status, data } = await managed().ask("POST", "/swarm/spawn-batch", body);
    expect(status).toBe(422);
    const { detail } = data as { detail: { type: string; loc: unknown[]; msg: unknown }[] };
    expect(detail.map(({ type, loc }) => [type, ...loc])).toEqual(
      wrong.map(([type, ...loc]) => [type, "body", ...loc]),
    );
    expect(detail.every(({ msg }) => typeof msg === "string")).toBe(true);
  });

  it("shows what it does not take", async () => {
    const { ask } = managed();
    const inputs = async (body: Record<string, unknown>) => {
      const { data } = await ask("POST", "/swarm/spawn-batch", body);
      return (data as { detail: { input: unknown }[] }).detail.map(({ input }) => input);
    };
    expect(await inputs({ group_size: 0 })).toEqual([{ group_size: 0 }, 0]);
    expect(await inputs({ config_paths: ["a", 7] })).toEqual([7]);
  });

  it("does not take a delay that is no time", async () => {
    const { app } = managed();
    const request = new Request("http://localhost/swarm/spawn-batch", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: '{"config_paths": ["a"], "group_delay": NaN}',
    });
    const answer = await app.handle(request);
    expect(answer.status).toBe(422);
    expect((await answer.json()).detail[0].loc).toEqual(["body", "group_delay"]);
  });

  it("starts none of them when one may not be started, or there are too many", async () => {
    const { app, ask, directory } = managed({ config: { max_agents: 2 } });
    const config = configIn(directory);
    expect(await ask("POST", "/swarm/spawn-batch", { config_paths: [config, "/etc/x.yaml"] })).toEqual({
      status: 400,
      data: { error: "config_path is outside the spawn config dir" },
    });
    expect(await ask("POST", "/swarm/spawn-batch", { config_paths: [config, config, config] })).toEqual({
      status: 422,
      data: { error: "config_paths must not exceed max agents (2)" },
    });
    expect(app.manager.fleet).toMatchObject({ desiredAgents: 0, agents: new Map() });
  });
});

describe("the size of the fleet, and whether the bust are replaced", () => {
  it("can be set", async () => {
    const { app, ask } = managed();
    expect(await ask("POST", "/swarm/desired", { count: "4" })).toEqual({ status: 200, data: { desired_agents: 4 } });
    expect(app.manager.fleet.desiredAgents).toBe(4);
    expect(await ask("POST", "/swarm/desired", {})).toEqual({ status: 200, data: { desired_agents: 0 } });
    expect(await ask("POST", "/swarm/bust-respawn", {})).toEqual({ status: 200, data: { bust_respawn: true } });
    expect(await ask("POST", "/swarm/bust-respawn", { enabled: true })).toMatchObject({ data: { bust_respawn: true } });
    expect(await ask("POST", "/swarm/bust-respawn", {})).toMatchObject({ data: { bust_respawn: false } });
    expect(app.manager.fleet.bustRespawn).toBe(false);
  });

  it.each([
    [{ count: "many" }, "count must be an integer"],
    [{ count: null }, "count must be an integer"],
    [{ count: -1 }, "count must be >= 0"],
    [{ count: 201 }, "count must be <= max agents (200)"],
  ])("cannot be %j", async (body, error) => {
    expect(await managed().ask("POST", "/swarm/desired", body)).toEqual({ status: 400, data: { error } });
  });

  it("is not set by something that is no object", async () => {
    const { ask } = managed();
    for (const path of ["/swarm/desired", "/swarm/bust-respawn", "/swarm/spawn-batch"]) {
      expect((await ask("POST", path, [] as never)).status).toBe(422);
    }
    expect(await ask("POST", "/swarm/bust-respawn", { enabled: "yes" })).toMatchObject({
      status: 422,
      data: { detail: [{ type: "bool_type", loc: ["body", "enabled"], input: "yes" }] },
    });
  });
});

describe("a body", () => {
  it.each([
    ["/swarm/desired", '{"count": 1}'],
    ["/swarm/bust-respawn", '{"enabled": true}'],
    ["/swarm/spawn-batch", '{"config_paths": []}'],
    ["/agent/agent_001/register", "{}"],
    ["/agent/agent_001/status", '{"state": "running"}'],
    ["/agent/agent_001/set-directive", '{"directive": "x"}'],
  ])("is taken by %s when it says that it is JSON, and is UTF-8", async (path, text) => {
    const { app } = managed();
    app.manager.fleet.agents.set("agent_001", newAgent("agent_001"));
    const refusals: unknown[] = [];
    const send = async (type: string | undefined, body: string) => {
      const answer = await app.handle(
        new Request(new URL(path, "http://localhost"), {
          method: "POST",
          headers: type === undefined ? {} : { "content-type": type },
          // As bytes, or the platform names a type itself.
          body: Buffer.from(body, "latin1"),
        }),
      );
      refusals.push([answer.status, (await answer.json()).detail]);
    };
    await send(undefined, text);
    await send("text/plain", text);
    await send("application/x-www-form-urlencoded", text);
    await send("application/json", '{"a": "\xff"}');
    const untyped = [422, "request body must be a JSON object"];
    expect(refusals).toEqual([untyped, untyped, untyped, [400, "There was an error parsing the body"]]);
    refusals.length = 0;
    await send("application/json", text);
    expect(refusals).not.toEqual([untyped]);
  });
});
