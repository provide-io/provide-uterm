#!/usr/bin/env node
//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

// The command line of the TypeScript port. Node strips the types, so this runs
// from source with no build step:
//
//   node bin/uterm-ts.mjs server --config server.toml

import "./telemetry.mjs";
import {configFromEnv,updateRuntimeConfig} from "@provide-io/telemetry";
import { runUterm } from "../src/cli/main.ts";
import { shutdownSignal } from "../src/cli/shutdown.ts";

process.exitCode = await runUterm(process.argv.slice(2), {
  env: process.env,
  managerDiagnostics(level) {
    const config=configFromEnv();
    const name="provide.uterm.manager";
    updateRuntimeConfig({logging:{logModuleLevels:{[name]:level??config.logModuleLevels[name]??config.logLevel}}});
  },
  say: (line) => process.stderr.write(`${line}\n`),
  print: (line) => process.stdout.write(`${line}\n`),
  terminal: () => ({ input: process.stdin, output: process.stdout }),
  until: () => shutdownSignal(),
});
