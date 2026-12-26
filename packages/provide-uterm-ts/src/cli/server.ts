//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm-ts server`: the hosted server, from the command line.
 *
 * Port of the Python module `provide.uterm.server.cli`. What it says goes to
 * standard error, one line for each thing, and never holds a credential.
 */

import { parseArgs } from "node:util";
import { replacePrivateFile } from "../file-io/index.ts";
import { bootstrapServer } from "../server/bootstrap.ts";
import { devTokenPath } from "../server/dev-token-file.ts";
import { requireFrontend } from "../server/frontend-files.ts";
import { serveApp } from "../server/node-http.ts";
import { movedTo } from "../server/public-url.ts";
import { loadServerDocument } from "../serverconfig/index.ts";
import { type Command, parsed, type Surroundings, UsageError } from "./command.ts";

/** How to run it. */
export const SERVER_USAGE = "usage: uterm-ts server [--config FILE] [--host HOST] [--port PORT] [--frontend-dir DIR]";

/** The variable that lets every WebSocket in as an admin's. Only `1` does. */
export const TEST_MODE_ENV = "UTERM_TEST_MODE";

/** What is said when it does. */
export const TEST_MODE_WARNING =
  `WARNING: ${TEST_MODE_ENV}=1 — websocket authentication is DISABLED and an admin principal is minted ` +
  "for any session. For tests only; never run a production server this way.";

/** The highest port there is. */
const MAX_PORT = 65_535;

/** What `argv` asks for: the configuration it names, with what it says besides over it, and the frontend. */
function optionsOf(argv: readonly string[]): { document: Record<string, unknown>; frontendDir: string | undefined } {
  const text = { type: "string" } as const;
  const options = { config: text, host: text, port: text, "frontend-dir": text } as const;
  const { values } = parsed(() => parseArgs({ args: [...argv], options }));
  const { config, host, port, "frontend-dir": frontendDir } = values;
  if (port !== undefined && !(/^\d+$/.test(port) && Number(port) <= MAX_PORT)) {
    throw new UsageError(`--port must be a number from 0 to ${MAX_PORT}, got ${JSON.stringify(port)}`);
  }
  if (frontendDir !== undefined) {
    requireFrontend(frontendDir);
  }
  const document = config === undefined ? {} : loadServerDocument(config);
  const server = movedTo((document.server as Record<string, unknown> | undefined) ?? {}, {
    ...(host && { host }),
    ...(port !== undefined && { port: Number(port) }),
  });
  return { document: { ...document, server }, frontendDir };
}

/**
 * Serve until it is time to stop.
 *
 * @returns The exit code: zero for a server that ran, one for one that failed.
 * @throws When it could not start.
 */
async function runServer(argv: readonly string[], { env, say, until }: Surroundings): Promise<number> {
  const testMode = env[TEST_MODE_ENV] === "1";
  const built = bootstrapServer({ ...optionsOf(argv), testMode });
  if (testMode) {
    say(TEST_MODE_WARNING);
  }
  const running = await serveApp(built.app, built.listen);
  const { runtimes, token } = built;
  let code = 0;
  let started: Promise<void> | undefined;
  try {
    say(`uterm server listening on ${running.baseUrl}`);
    if (token !== "") {
      const path = devTokenPath(env);
      replacePrivateFile(path, token);
      say(`development token in ${path}`);
    }
    // Not waited for: a host that does not answer keeps nobody from the others.
    started = runtimes.startAutoStart();
    await until();
  } catch (error) {
    say(`uterm-ts server: ${(error as Error).message}`);
    code = 1;
  }
  // The connectors go down after the socket does, so nothing is torn out from
  // under a request that was already being served.
  await running.close();
  await runtimes.stopAll();
  await started;
  return code;
}

export const SERVER: Command = { usage: SERVER_USAGE, run: runServer };
