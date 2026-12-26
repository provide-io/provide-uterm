//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which command of `uterm-ts` was asked for. One line for each. */

import { AUDIT } from "./audit.ts";
import { type Command, type Surroundings, UsageError } from "./command.ts";
import { GATEWAY } from "./gateway.ts";
import { INSPECT } from "./inspect-command.ts";
import { LISTEN } from "./listen.ts";
import { MANAGER } from "./manager.ts";
import { PROXY } from "./proxy.ts";
import { SERVER } from "./server.ts";
import { SHARE } from "./share-command.ts";
import { SSH_KEY } from "./ssh-key.ts";
import { TUNNEL } from "./tunnel-command.ts";
import { WATCH } from "./watch-command.ts";

const COMMANDS: ReadonlyMap<string | undefined, Command> = new Map([
  ["server", SERVER],
  ["manager", MANAGER],
  ["audit", AUDIT],
  ["proxy", PROXY],
  ["listen", LISTEN],
  ["gateway", GATEWAY],
  ["ssh-key", SSH_KEY],
  ["share", SHARE],
  ["tunnel", TUNNEL],
  ["inspect", INSPECT],
  ["watch", WATCH],
]);

/** Whether `argv` asks how to call something, before the command of somebody else begins in it. */
function asksForHelp(argv: readonly string[]): boolean {
  const own = argv.includes("--") ? argv.slice(0, argv.indexOf("--")) : argv;
  return own.includes("--help") || own.includes("-h");
}

/** Run one, and return the exit code: two for one there is not, or that was not called as it can be. */
export async function runUterm([name, ...rest]: readonly string[], surroundings: Surroundings): Promise<number> {
  const command = COMMANDS.get(name);
  if (command === undefined) {
    const asked = asksForHelp([String(name)]);
    for (const { usage } of COMMANDS.values()) {
      surroundings[asked ? "print" : "say"](usage);
    }
    return asked ? 0 : 2;
  }
  if (asksForHelp(rest)) {
    surroundings.print(command.usage);
    return 0;
  }
  try {
    return await command.run(rest, surroundings);
  } catch (error) {
    if (error instanceof UsageError) {
      surroundings.say(error.message);
      surroundings.say(command.usage);
      return 2;
    }
    surroundings.say(`uterm-ts ${name}: ${(error as Error).message}`);
    return 1;
  }
}
