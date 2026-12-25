//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which command of `uterm-ts` was asked for. One line for each. */

import { AUDIT } from "./audit.ts";
import { type Command, type Surroundings, UsageError } from "./command.ts";
import { PROXY } from "./proxy.ts";
import { SERVER } from "./server.ts";

const COMMANDS: ReadonlyMap<string | undefined, Command> = new Map([
  ["server", SERVER],
  ["audit", AUDIT],
  ["proxy", PROXY],
]);

/** Run one, and return the exit code: two for one there is not, or that was not called as it can be. */
export async function runUterm([name, ...rest]: readonly string[], surroundings: Surroundings): Promise<number> {
  const command = COMMANDS.get(name);
  if (command === undefined) {
    for (const { usage } of COMMANDS.values()) {
      surroundings.say(usage);
    }
    return 2;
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
