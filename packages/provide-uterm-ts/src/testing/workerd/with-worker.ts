//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Run a command beside a deployment in a workerd of this machine:
 *
 *     node src/testing/workerd/with-worker.ts COMMAND ARGUMENT...
 *
 * The command is told where that is and how to be let in by the variables that
 * the end-to-end tests of `packages/provide-uterm-cloudflare` read. The exit
 * status is the command's.
 */

import { spawn } from "node:child_process";
import { once } from "node:events";
import { tokenFor, WORKER_TOKEN } from "../cf-callers.ts";
import { LocalWorkerd } from "./local-workerd.ts";

const [command, ...options] = process.argv.slice(2);
if (command === undefined) {
  throw new Error("usage: with-worker.ts COMMAND ARGUMENT...");
}
const app = await LocalWorkerd.start();
try {
  const child = spawn(command, options, {
    stdio: "inherit",
    env: {
      ...process.env,
      // Has the tests take the address below, and run those that a Worker in Python only passes at Cloudflare.
      REAL_CF: "1",
      REAL_CF_URL: app.origin,
      CF_E2E_JWT: await tokenFor("e2e", ["admin"]),
      CF_WORKER_BEARER_TOKEN: WORKER_TOKEN,
    },
  });
  const [code] = (await once(child, "exit")) as [number | null];
  process.exitCode = code ?? 1;
} finally {
  await app.stop();
}
