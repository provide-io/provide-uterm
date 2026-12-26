//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which sessions start a program on the machine of the server: those of the type `pty`, and no others. */

import * as processes from "node:child_process";
import { beforeEach, expect, it, vi } from "vitest";
import { registeredTypes } from "../../connectors/index.ts";
import { spawnInTerminal } from "../../pty/spawn.ts";
import { noopLogger } from "../../telemetry/index.ts";
import { ADMIN, ask, serve } from "../../testing/served.ts";
import { registerHostedConnectors } from "./index.ts";

vi.mock("node:child_process", async (original) =>
  Object.fromEntries(Object.entries(await original<object>()).map(([name, it]) => [name, vi.fn(it as () => void)])),
);
vi.mock("../../pty/spawn.ts", () => ({ spawnInTerminal: vi.fn(() => Promise.reject(new Error("a program"))) }));

registerHostedConnectors(noopLogger);
beforeEach(() => void vi.clearAllMocks());

/** How many programs were asked for. */
const started = () =>
  [spawnInTerminal, processes.spawn, processes.exec, processes.execFile, processes.fork, processes.spawnSync].flatMap(
    (one) => vi.mocked(one as unknown as () => void).mock.calls,
  ).length;

/** Have a session of a kind, which says what to run, and start it. */
async function start(kind: string, settings: object) {
  const server = serve([], { security: { block_private_connector_targets: false } });
  const definition = { session_id: "s1", connector_type: kind, connector_config: settings };
  const made = await ask(server, "POST", "/api/sessions", definition, ADMIN);
  await ask(server, "POST", "/api/sessions/s1/connect", {}, ADMIN);
  await server.runtimes.stopAll();
  return made.status;
}

it("are those of a local terminal", async () => {
  expect(await start("pty", { command: "/bin/sh" })).toBe(200);
  expect(started()).toBe(1);
});

it.each([...registeredTypes()].filter((kind) => kind !== "pty"))(
  "are none of the kind %s, whatever is asked",
  async (kind) => {
    await start(kind, {});
    await start(kind, { command: "/bin/sh", cwd: "/", args: ["-c", "true"] });
    expect(started()).toBe(0);
  },
);
