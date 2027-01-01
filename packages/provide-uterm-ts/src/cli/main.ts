//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which command of `uterm-ts` was asked for. One line for each. */

import { SERVER_PORT } from "../defaults/index.ts";
import { SERVER_VERSION } from "../server/bootstrap.ts";
import { AUDIT } from "./audit.ts";
import { type Command, type Group, type Surroundings, UsageError, usageOf } from "./command.ts";
import { checkFrontendAssets, runDoctor } from "./doctor.ts";
import { GATEWAY } from "./gateway.ts";
import { INSPECT } from "./inspect-command.ts";
import { LISTEN } from "./listen.ts";
import { MANAGER } from "./manager.ts";
import { DEFAULT_MCP_ROLE, DEFAULT_MCP_URL, runMcpConfig } from "./mcp-config.ts";
import { DEFAULT_OPEN_URL, type OpenCommandResult, readDevToken, resolveDevTokenPath, runOpen } from "./open.ts";
import { PROXY } from "./proxy.ts";
import { SERVER } from "./server.ts";
import { SHARE } from "./share-command.ts";
import { SSH_KEY } from "./ssh-key.ts";
import { TUNNEL } from "./tunnel-command.ts";
import { WATCH } from "./watch-command.ts";
import { ATTACH, WORKER } from "./worker.ts";

function localCommand(
  usage: string,
  options: Command["options"],
  invoke: (args: readonly string[], env: Surroundings["env"]) => OpenCommandResult | Promise<OpenCommandResult>,
): Command {
  return {
    usage,
    options,
    async run(args, surroundings) {
      const { stdout, stderr, exitCode } = await invoke(args, surroundings.env);
      if (exitCode === 2) throw new UsageError(stderr.trimEnd());
      if (stdout) surroundings.print(stdout.trimEnd());
      if (stderr) surroundings.say(stderr.trimEnd());
      return exitCode;
    },
  };
}

/** In the order of the reference. */
export const COMMANDS: ReadonlyMap<string | undefined, Command | Group> = new Map<string, Command | Group>([
  ["server", SERVER],
  ["share", SHARE],
  ["tunnel", TUNNEL],
  ["inspect", INSPECT],
  ["watch", WATCH],
  ["gateway", GATEWAY],
  ["ssh-key", SSH_KEY],
  ["proxy", PROXY],
  ["listen", LISTEN],
  ["audit", AUDIT],
  [
    "doctor",
    localCommand(
      "usage: uterm-ts doctor [--port PORT] [--json]",
      { port: { type: "string", default: String(SERVER_PORT) }, json: { type: "boolean" } },
      (args, env) =>
        runDoctor(args, {
          tokenPath: resolveDevTokenPath(undefined, env),
          checkFrontend: () => checkFrontendAssets(undefined, env.UTERM_FRONTEND_DIR ?? ""),
        }),
    ),
  ],
  [
    "mcp-config",
    localCommand(
      "usage: uterm-ts mcp-config [--url URL] [--role viewer|operator|admin]",
      { url: { type: "string", default: DEFAULT_MCP_URL }, role: { type: "string", default: DEFAULT_MCP_ROLE } },
      runMcpConfig,
    ),
  ],
  [
    "open",
    localCommand(
      "usage: uterm-ts open [--url URL] [--token TOKEN] [--no-browser]",
      {
        url: { type: "string", default: DEFAULT_OPEN_URL },
        token: { type: "string" },
        "no-browser": { type: "boolean" },
      },
      (args, env) => runOpen(args, { readDevToken: () => readDevToken(undefined, env) }),
    ),
  ],
  ["worker", WORKER],
  ["attach", ATTACH],
  ["manager", MANAGER],
]);

/** Whether `argv` asks how to call something, before the command of somebody else begins in it. */
function asksForHelp(argv: readonly string[]): boolean {
  const own = argv.includes("--") ? argv.slice(0, argv.indexOf("--")) : argv;
  return own.includes("--help") || own.includes("-h");
}

/** The names of the actions, for whoever has to choose one. */
function choiceOf(names: readonly string[]): string {
  return names.join(", ").replace(/, ([^,]*)$/, " or $1");
}

/** Run one, and return the exit code: two for one there is not, or that was not called as it can be. */
export async function runUterm(argv: readonly string[], surroundings: Surroundings): Promise<number> {
  const [name, ...rest] = argv;
  if (name === "--version" || name === "-V") {
    surroundings.print(`uterm ${SERVER_VERSION} (TypeScript)`);
    return 0;
  }
  const found = COMMANDS.get(name);
  if (found === undefined) {
    const asked = asksForHelp([String(name)]);
    surroundings[asked ? "print" : "say"]("usage: uterm-ts -V | --version");
    for (const one of COMMANDS.values()) {
      surroundings[asked ? "print" : "say"](usageOf(one));
    }
    return asked ? 0 : 2;
  }
  const command = "actions" in found ? found.actions.get(String(rest[0])) : found;
  if (asksForHelp(rest)) {
    surroundings.print(usageOf(command ?? found));
    return 0;
  }
  if (command === undefined) {
    surroundings.say(`an action is needed: ${choiceOf([...(found as Group).actions.keys()])}`);
    surroundings.say(usageOf(found));
    return 2;
  }
  try {
    return await command.run(command === found ? rest : rest.slice(1), surroundings);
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
