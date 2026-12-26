//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { MANAGER_CONFIG_DEFAULTS, MAX_AGENTS_LIMIT, MAX_WAIT_S, type ManagerConfig, managerConfig } from "./config.ts";

describe("the configuration of the manager", () => {
  it("is the defaults unless something else is given", () => {
    expect(managerConfig()).toEqual(MANAGER_CONFIG_DEFAULTS);
    expect(managerConfig({ port: 0, state_file: "s.json", host: undefined as never })).toEqual({
      ...MANAGER_CONFIG_DEFAULTS,
      port: 0,
      state_file: "s.json",
    });
  });

  it("has a directory for each kind of file", () => {
    const { log_dir, timeseries_dir } = MANAGER_CONFIG_DEFAULTS;
    expect(managerConfig({ log_dir: "", timeseries_dir: "" })).toMatchObject({ log_dir, timeseries_dir });
    expect(managerConfig({ save_interval_s: 0 }).save_interval_s).toBe(60);
    expect(() => managerConfig({ save_interval_s: Number.NaN })).toThrow("save_interval_s");
    expect(managerConfig({ log_dir: "a", timeseries_dir: "b" })).toMatchObject({ log_dir: "a", timeseries_dir: "b" });
  });

  it("knows no other setting", () => {
    expect(() => managerConfig({ prot: 80 } as never)).toThrow("prot is not a setting of the manager");
    expect(() => managerConfig({ toString: 80 } as never)).toThrow("toString is not a setting of the manager");
  });

  it.each<[keyof ManagerConfig, unknown]>([
    ["host", 1],
    ["port", "80"],
    ["port", null],
    ["auto_shutdown_enabled", "yes"],
    ["cors_origins", "https://a.example"],
    ["cors_origins", [1]],
    ["egress_proxy_url", 3],
  ])("refuses a %s of another type", (name, value) => {
    expect(() => managerConfig({ [name]: value })).toThrow(`${name} is not of the type it has to be`);
  });

  it.each<[keyof ManagerConfig, unknown]>([
    ["host", ""],
    ["host", "a b"],
    ["host", "a\nb"],
    ["host", "a\u007fb"],
    ["port", 65_536],
    ["port", -1],
    ["port", 1.5],
    ["max_agents", MAX_AGENTS_LIMIT + 1],
    ["max_agents", -1],
    ["heartbeat_timeout_s", Number.NaN],
    ["health_check_interval_s", -1],
    ["save_interval_s", Number.POSITIVE_INFINITY],
    ["worker_rlimit_as_mb", 0.5],
    ["auto_shutdown_grace_s", MAX_WAIT_S + 1],
    ["timeseries_interval_s", -1],
    ["spawn_policy_webhook_timeout_s", -1],
    ["worker_rlimit_nofile_soft", -1],
    ["worker_rlimit_nofile_hard", -1],
    ["worker_rlimit_cpu_s", -1],
    ["auth_token_env_var", "A B"],
    ["auth_worker_token_env_var", ""],
    ["worker_env_prefix", ""],
  ])("refuses a %s of %j, and does not repeat it", (name, value) => {
    expect(() => managerConfig({ [name]: value })).toThrow(new RegExp(`^${name} must be [^"]*$`));
  });

  it("takes the largest there may be", () => {
    const most = { port: 65_535, max_agents: MAX_AGENTS_LIMIT, auto_shutdown_grace_s: MAX_WAIT_S };
    expect(managerConfig(most)).toMatchObject(most);
  });

  it("takes a proxy, and says what is wrong with one", () => {
    const egress_proxy_url = "http://proxy.example:3128";
    expect(managerConfig({ egress_proxy_url })).toMatchObject({ egress_proxy_url });
    expect(managerConfig({ egress_proxy_url: null })).toMatchObject({ egress_proxy_url: null });
    expect(() => managerConfig({ egress_proxy_url: "ftp://proxy.example" })).toThrow(/^egress_proxy_url/);
  });
});
