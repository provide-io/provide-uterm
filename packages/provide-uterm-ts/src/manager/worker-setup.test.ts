//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { loadSpec } from "../testing/golden.ts";
import { configIn, placedIn, scratch } from "../testing/manager.ts";
import { recording } from "../testing/recording-logger.ts";
import { newAgent } from "./agent.ts";
import { deriveAgentToken } from "./auth.ts";
import { managerConfig } from "./config.ts";
import { Fleet } from "./fleet.ts";
import type { ManagerOptions } from "./plugins.ts";
import { parseWorkerConfig, readWorkerConfig, workerEnvironment, workerKind } from "./worker-setup.ts";

describe("parseWorkerConfig", () => {
  it.each([
    ["worker_type: custom\nfoo: bar\n", "custom"],
    ["# worker_type: no\nworker_type: 'custom' # yes\n", "custom"],
    ["child:\n  worker_type: nested\n", "default"],
    ['{"worker_type": "json"}', "json"],
    ["worker_type: 3", "3"],
    ["worker_type: y", "y"],
    ["worker_type: yes", "True"],
    ["worker_type:\n", "default"],
    ["", "default"],
    ["---\n", "default"],
    ["worker_type: a\nworker_type: b\n", "b"],
  ])("reads the kind of worker of %j", (text, expected) => {
    expect(parseWorkerConfig(text).workerType).toBe(expected);
  });

  it("reads values as the reference does", () => {
    expect(parseWorkerConfig("a: +.5\nb: 08:30\nc: 012\nd: off\ne: !!bool y\nf: 1:30\n").raw).toEqual({
      a: "+.5",
      b: "08:30",
      c: 10,
      d: false,
      e: true,
      f: 90,
    });
  });

  it.each(["- a\n- b\n", "a: 1\n---\nb: 2\n", "a: [unclosed", "!!js/function 'x'"])("does not take %j", (text) => {
    expect(() => parseWorkerConfig(text)).toThrow();
  });
});

describe("readWorkerConfig", () => {
  it("goes on without what it cannot read, and does not say what is in it", () => {
    const directory = scratch();
    const { logger, lines, events } = recording();
    const nothing = { workerType: "default", raw: {} };
    expect(readWorkerConfig(configIn(directory), { logger })).toEqual({ ...nothing, raw: { worker_type: "default" } });
    expect(lines).toEqual([]);
    const { marker } = loadSpec<{ marker: string }>("manager_diagnostics.json");
    const broken = configIn(directory, marker + ".yaml", "password: [hunter2"); // pragma: allowlist secret
    expect(readWorkerConfig(broken, { logger })).toEqual(nothing);
    const big = configIn(directory, "big.yaml", `a: ${"b".repeat(1024 * 1024)}`);
    expect(readWorkerConfig(big, { logger })).toEqual(nothing);
    expect(events("worker_type_read_failed")).toHaveLength(2);
    expect(JSON.stringify(lines)).not.toContain(directory);
    expect(JSON.stringify(lines)).not.toContain(marker);
    expect(JSON.stringify(lines)).not.toContain("hunter2");
  });
});

describe("workerKind", () => {
  const [one, two] = [{ module: "one" }, { module: "two" }];

  it("is the one by that name, or the only one there is when none is named", () => {
    expect(workerKind({ one, two }, "two", "c.yaml")).toBe(two);
    expect(workerKind({ one }, "default", "c.yaml")).toBe(one);
    expect(workerKind({ one, default: two }, "default", "c.yaml")).toBe(two);
  });

  it.each([
    [{ two, one }, "zzz", "['one', 'two']"],
    [{ two, one }, "default", "['one', 'two']"],
    [{ one }, "other", "['one']"],
    [{ one }, "toString", "['one']"],
    [{}, "default", "[]"],
  ])("has to be one of %j", (workers, type, known) => {
    expect(() => workerKind(workers, type, "/c.yaml")).toThrow(
      `Unknown worker_type '${type}' in /c.yaml. Registered: ${known}`,
    );
  });
});

describe("the environment of a worker", () => {
  const SECRET = "fleet-secret"; // pragma: allowlist secret

  function fleet(options: Pick<ManagerOptions, "env">, more = {}): Fleet {
    const config = managerConfig({ ...placedIn(scratch()), ...more });
    return new Fleet(config, { logger: recording().logger, now: () => 0, ...options });
  }

  const PLAIN = { style: "", base: "" };

  it("is what it may see of the manager's", () => {
    const env = {
      PATH: "/bin",
      HOME: undefined,
      AWS_SECRET_ACCESS_KEY: "unrelated", // pragma: allowlist secret
      UTERM_X: "1",
      UTERM_MANAGER_API_TOKEN: "operator",
      UTERM_MANAGER_WORKER_TOKEN: SECRET,
    };
    expect(workerEnvironment(fleet({ env }), "a1", { module: "m" }, {}, PLAIN)).toEqual({
      PATH: "/bin",
      UTERM_X: "1",
      UTERM_MANAGER_API_TOKEN: deriveAgentToken(SECRET, "a1"),
    });
  });

  it("has no token of the manager's under another name either", () => {
    const env = { UTERM_OP: "operator", UTERM_FLEET: SECRET };
    const names = { auth_token_env_var: "UTERM_OP", auth_worker_token_env_var: "UTERM_FLEET" };
    const seen = workerEnvironment(fleet({ env }, names), "a1", { module: "m" }, {}, PLAIN);
    expect(Object.values(seen)).toEqual([deriveAgentToken(SECRET, "a1")]);
  });

  it("is this process's unless another is given", () => {
    expect(workerEnvironment(fleet({}), "a1", { module: "m" }, {}, PLAIN).PATH).toBe(process.env.PATH);
  });

  it("says how the workers name themselves, and holds what their kind adds", () => {
    const kind = {
      module: "m",
      configureEnv: (env: Record<string, string>, agent: { agent_id: string }, raw: Record<string, unknown>) => {
        env.SEEN = `${agent.agent_id} ${raw.level}`;
      },
    };
    const swarm = fleet({ env: {} });
    const naming = { style: "themed", base: "crew" };
    const named = { UTERM_NAME_STYLE: "themed", UTERM_NAME_BASE: "crew" };
    expect(workerEnvironment(swarm, "a1", kind, { level: 3 }, naming)).toEqual(named);
    swarm.agents.set("a1", newAgent("a1"));
    expect(workerEnvironment(swarm, "a1", kind, { level: 3 }, naming)).toEqual({ ...named, SEEN: "a1 3" });
    expect(workerEnvironment(swarm, "a1", { module: join("m") }, {}, naming)).toEqual(named);
  });
});
