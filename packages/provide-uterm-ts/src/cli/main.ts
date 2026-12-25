//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which command of `uterm-ts` was asked for. One line for each. */

import { runServer, SERVER_USAGE, type ServerSurroundings } from "./server.ts";

type Command = (argv: readonly string[], surroundings: ServerSurroundings) => Promise<number>;

const COMMANDS: ReadonlyMap<string | undefined, Command> = new Map([["server", runServer]]);

/** Run one, and return the exit code: two for one there is not. */
export async function runUterm(argv: readonly string[], surroundings: ServerSurroundings): Promise<number> {
  const [name, ...rest] = argv;
  const command = COMMANDS.get(name);
  if (command === undefined) {
    surroundings.say(SERVER_USAGE);
    return 2;
  }
  return command(rest, surroundings);
}
