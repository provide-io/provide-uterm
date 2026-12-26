//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The command line, by its commands. */

import { EventEmitter } from "node:events";
import { describe, expect, it } from "vitest";
import { noTerminal } from "../testing/command.ts";
import { AUDIT_USAGE } from "./audit.ts";
import { GATEWAY_USAGE } from "./gateway.ts";
import { INSPECT_USAGE } from "./inspect-command.ts";
import { LISTEN_USAGE } from "./listen.ts";
import { runUterm } from "./main.ts";
import { MANAGER } from "./manager.ts";
import { PROXY_USAGE } from "./proxy.ts";
import { SERVER_USAGE } from "./server.ts";
import { SHARE_USAGE } from "./share-command.ts";
import { shutdownSignal } from "./shutdown.ts";
import { SSH_KEY_USAGE } from "./ssh-key.ts";
import { TUNNEL_COMMAND_USAGE } from "./tunnel-command.ts";
import { WATCH_USAGE } from "./watch-command.ts";

const USAGES = [
  SERVER_USAGE,
  MANAGER.usage,
  AUDIT_USAGE,
  PROXY_USAGE,
  LISTEN_USAGE,
  GATEWAY_USAGE,
  SSH_KEY_USAGE,
  SHARE_USAGE,
  TUNNEL_COMMAND_USAGE,
  INSPECT_USAGE,
  WATCH_USAGE,
];

describe("uterm-ts", () => {
  const run = async (...argv: string[]) => {
    const said: string[] = [];
    const printed: string[] = [];
    const code = await runUterm(argv, {
      env: {},
      say: (line) => said.push(line),
      print: (line) => printed.push(line),
      terminal: noTerminal,
      until: async () => undefined,
    });
    return { code, said, printed };
  };

  it.each([[[]], [["serve"]]])("has no command %j", async (argv) => {
    expect(await run(...argv)).toEqual({ code: 2, said: USAGES, printed: [] });
  });

  it.each(["--help", "-h"])("says how it is called when asked with %s", async (flag) => {
    expect(await run(flag)).toEqual({ code: 0, said: [], printed: USAGES });
    expect(await run("listen", "ws://h/", flag)).toEqual({ code: 0, said: [], printed: [LISTEN_USAGE] });
    // Behind the marker it is an argument like any other.
    expect((await run("listen", "--", "ws://h/", flag)).code).toBe(2);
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
