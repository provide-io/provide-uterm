//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The command line, by its commands. */

import { EventEmitter } from "node:events";
import { describe, expect, it } from "vitest";
import { AUDIT_USAGE } from "./audit.ts";
import { runUterm } from "./main.ts";
import { PROXY_USAGE } from "./proxy.ts";
import { SERVER_USAGE } from "./server.ts";
import { shutdownSignal } from "./shutdown.ts";

describe("uterm-ts", () => {
  const run = async (...argv: string[]) => {
    const said: string[] = [];
    const code = await runUterm(argv, {
      env: {},
      say: (line) => said.push(line),
      print: () => undefined,
      until: async () => undefined,
    });
    return { code, said };
  };

  it.each([[[]], [["serve"]]])("has no command %j", async (argv) => {
    expect(await run(...argv)).toEqual({ code: 2, said: [SERVER_USAGE, AUDIT_USAGE, PROXY_USAGE] });
  });

  it("hands a command what comes after it", async () => {
    const { code, said } = await run("server", "--port", "none");
    expect([code, said[0]]).toEqual([2, '--port must be a number from 0 to 65535, got "none"']);
  });
});

describe("a command that runs until it is stopped", () => {
  it.each(["SIGINT", "SIGTERM"])("is by %s, and leaves the next one alone", async (signal) => {
    const process = new EventEmitter();
    const stopped = shutdownSignal(process);
    process.emit(signal);
    await stopped;
    expect([process.listenerCount("SIGINT"), process.listenerCount("SIGTERM")]).toEqual([0, 0]);
  });
});
