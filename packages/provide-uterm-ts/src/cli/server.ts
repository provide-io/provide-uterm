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
import { type BootstrappedServer, bootstrapServer } from "../server/bootstrap.ts";
import { devTokenPath } from "../server/dev-token-file.ts";
import { requireFrontend } from "../server/frontend-files.ts";
import { type RunningServer, serveApp } from "../server/node-http.ts";
import { loadServerDocument } from "../serverconfig/index.ts";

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

/** What the command runs in. */
export interface ServerSurroundings {
  env: Readonly<Record<string, string | undefined>>;
  /** Tell whoever started it something. */
  say(line: string): void;
  /** Resolves when it is time to stop. */
  until(): Promise<void>;
}

/** Something wrong with how the command was called. */
class UsageError extends Error {}

/** What `argv` asks for: the configuration it names, with what it says besides over it, and the frontend. */
function optionsOf(argv: readonly string[]): { document: Record<string, unknown>; frontendDir: string | undefined } {
  let values: { config?: string; host?: string; port?: string; "frontend-dir"?: string };
  try {
    const text = { type: "string" } as const;
    const options = { config: text, host: text, port: text, "frontend-dir": text } as const;
    ({ values } = parseArgs({ args: [...argv], options }));
  } catch (error) {
    throw new UsageError((error as Error).message);
  }
  const { config, host, port, "frontend-dir": frontendDir } = values;
  if (port !== undefined && !(/^\d+$/.test(port) && Number(port) <= MAX_PORT)) {
    throw new UsageError(`--port must be a number from 0 to ${MAX_PORT}, got ${JSON.stringify(port)}`);
  }
  if (frontendDir !== undefined) {
    requireFrontend(frontendDir);
  }
  const document = config === undefined ? {} : loadServerDocument(config);
  const server = {
    ...(document.server as Record<string, unknown> | undefined),
    ...(host && { host }),
    ...(port !== undefined && { port: Number(port) }),
  };
  return { document: { ...document, server }, frontendDir };
}

/**
 * Serve until it is time to stop.
 *
 * @returns The exit code: zero for a server that ran, one for one that could
 *   not start, two for a command nobody can make sense of.
 */
export async function runServer(argv: readonly string[], { env, say, until }: ServerSurroundings): Promise<number> {
  let built: BootstrappedServer;
  let running: RunningServer;
  try {
    const testMode = env[TEST_MODE_ENV] === "1";
    built = bootstrapServer({ ...optionsOf(argv), testMode });
    if (testMode) {
      say(TEST_MODE_WARNING);
    }
    running = await serveApp(built.app, built.listen);
  } catch (error) {
    if (error instanceof UsageError) {
      say(error.message);
      say(SERVER_USAGE);
      return 2;
    }
    say(`uterm-ts server: ${(error as Error).message}`);
    return 1;
  }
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
