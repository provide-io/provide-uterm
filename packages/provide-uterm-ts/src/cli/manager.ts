//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm-ts manager`: a manager without a game, from the command line.
 *
 * Port of `provide.uterm.manager.cli`. An option it does not know is an error
 * and not something to leave out: the reference takes `--prot 80` for nothing.
 */

import { parseArgs } from "node:util";
import { createManagerApp, serveManager } from "../manager/app.ts";
import { type Command, parsed, portOf, type Surroundings } from "./command.ts";

const TEXT = { type: "string" } as const;
const OPTIONS = { host: TEXT, port: TEXT } as const;

async function runManager(argv: readonly string[], { env, say, until }: Surroundings): Promise<number> {
  const { values } = parsed(() => parseArgs({ args: [...argv], options: OPTIONS }));
  const { host, port } = values;
  const app = createManagerApp(
    { ...(host !== undefined && { host }), ...(port !== undefined && { port: portOf("--port", port) }) },
    { env },
  );
  const running = await serveManager(app);
  say(`uterm manager listening on ${running.baseUrl}`);
  await Promise.race([until(), app.manager.idle]);
  await running.close();
  return 0;
}

export const MANAGER: Command = {
  usage: "usage: uterm-ts manager [--host HOST] [--port PORT]",
  options: OPTIONS,
  run: runManager,
};
