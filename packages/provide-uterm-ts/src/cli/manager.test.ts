//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { getConfig } from "@provide-io/telemetry";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { WebSocket } from "ws";
import * as app from "../manager/app.ts";
import { noTerminal, startCommand } from "../testing/command.ts";
import { placedIn } from "../testing/manager.ts";
import { MANAGER } from "./manager.ts";

/** Have what the command starts keep its files in a place of its own, with `more` settings that it has no option for. */
function placed(more = {}): void {
  const directory = mkdtempSync(join(tmpdir(), "uterm-manager-"));
  const create = app.createManagerApp;
  const spy = vi
    .spyOn(app, "createManagerApp")
    .mockImplementation((config, options) => create({ ...placedIn(directory), ...more, ...config }, options));
  onTestFinished(() => {
    spy.mockRestore();
    rmSync(directory, { recursive: true, force: true });
  });
}

/** Where a command said that it listens. */
function listensAt(said: readonly string[]): string {
  return said.join("\n").match(/listening on (\S+)/)?.[1] as string;
}

describe("uterm-ts manager", () => {
  it.each([
    [[], undefined],
    [["--log-level", " WaRnInG "], "warn"],
  ] as const)("leaves host settings alone for %j", async (args, level) => {
    placed();
    const config = getConfig();
    const managerDiagnostics = vi.fn();
    await MANAGER.run(["--port", "0", ...args], {
      managerDiagnostics,
      env: {},
      say: vi.fn(),
      print: vi.fn(),
      terminal: noTerminal,
      until: async () => {},
    });
    expect(managerDiagnostics).toHaveBeenCalledWith(level);
    expect(getConfig()).toBe(config);
  });

  it("serves a manager until it is told to stop", async () => {
    placed();
    const { up, said, stop } = startCommand(["manager", "--host", "localhost", "--port", "0"]);
    await up;
    const answer = await fetch(`${listensAt(said)}/health`);
    expect(await answer.json()).toEqual({ status: "ok" });
    expect(await stop()).toBe(0);
    await expect(fetch(`${listensAt(said)}/health`)).rejects.toThrow();
  });

  it("asks for the token its environment has", async () => {
    placed();
    const env = { UTERM_MANAGER_API_TOKEN: "operator" }; // pragma: allowlist secret
    const { up, said } = startCommand(["manager"], env);
    await up;
    expect((await fetch(`${listensAt(said)}/health`)).status).toBe(401);
    expect(said.join("\n")).not.toContain("operator");
  });

  it("stops by itself when nobody needs it any more", async () => {
    placed({ auto_shutdown_enabled: true, auto_shutdown_grace_s: 0 });
    const { up, said, code } = startCommand(["manager"]);
    await up;
    const client = new WebSocket(`${listensAt(said).replace("http", "ws")}/ws/mcp-client`);
    await new Promise((resolve) => client.once("open", resolve));
    client.close();
    expect(await code).toBe(0);
  });

  it("does not start where anybody could reach it", async () => {
    placed();
    const { said, code } = startCommand(["manager", "--host", "0.0.0.0"]);
    expect(await code).toBe(1);
    expect(said.join("\n")).toContain("Manager API token is required when binding to a non-loopback host");
  });

  it.each([["--port", "x"], ["--log-level", "unknown"], ["--config", "swarm.yaml"], ["extra"]])(
    "does not make sense of %s",
    async (...argv) => {
      const { said, code } = startCommand(["manager", ...argv]);
      expect(await code).toBe(2);
      expect(said.join("\n")).toContain("usage: uterm-ts manager");
    },
  );
});
