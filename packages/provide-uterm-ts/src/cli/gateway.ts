//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm-ts gateway`: let people log in to a server with `ssh`.
 *
 * Port of the Python module `provide.uterm.cli.gateway`.
 */

import { basename, resolve } from "node:path";
import { parseArgs } from "node:util";
import { BIND_ALL, GATEWAY_SSH_PORT, LOOPBACK } from "../defaults/index.ts";
import { createKeys, type GatewayKeys, loadKeys } from "../gateway/key-files.ts";
import { NoSshLoginError, ServerClient } from "../gateway/server-client.ts";
import { startSshGateway } from "../gateway/ssh-gateway.ts";
import { isGatewayId } from "../serverconfig/gateways.ts";
import { type Command, parsed, portOf, type Surroundings, UsageError } from "./command.ts";

export const GATEWAY_USAGE = [
  "usage: uterm-ts gateway init DIR",
  "       uterm-ts gateway run --server URL --id ID --keys DIR [--ca FILE] [--bind ADDR] [--port PORT]",
].join("\n");

/** What a gateway is called whose directory has no name for one. */
const DEFAULT_ID = "gateway";

/** Make both keys, and say what the server and the clients have to know. */
function init(argv: readonly string[], { print }: Surroundings): number {
  const { positionals } = parsed(() => parseArgs({ args: [...argv], options: {}, allowPositionals: true }));
  const [directory, ...more] = positionals;
  if (directory === undefined || more.length > 0) {
    throw new UsageError("one DIR is needed");
  }
  let keys: GatewayKeys;
  try {
    keys = createKeys(directory);
  } catch (error) {
    const { code, path } = error as NodeJS.ErrnoException;
    throw code === "EEXIST" ? new Error(`${path} is there already, and stays as it is`) : error;
  }
  const name = basename(resolve(directory));
  print(`The keys are in ${directory}. Keep them where nobody else can read them.\n`);
  print("Lines for the configuration of the server:\n");
  print(`[[auth.gateways]]\nid = "${isGatewayId(name) ? name : DEFAULT_ID}"`);
  print(`public_key = """\n${keys.publicPem}"""\n`);
  print(`The fingerprint of the host key, for people who connect: ${keys.hostKeyFingerprint}`);
  print(`The same for a known_hosts, after the name of the host:\n${keys.hostKeyLine}`);
  return 0;
}

/** The value of an option that is needed. */
function needed(name: string, value: string | undefined): string {
  if (value === undefined) {
    throw new UsageError(`${name} is needed`);
  }
  return value;
}

/**
 * Ask the server once about a key that nobody has, to learn whether it has the doors.
 *
 * One that does not answer may do so later.
 *
 * @throws {Error} If it has none.
 */
async function needsSshLogin(server: ServerClient, keys: GatewayKeys): Promise<void> {
  try {
    await server.isKnown({ fingerprint: keys.hostKeyFingerprint, address: LOOPBACK });
  } catch (error) {
    if (error instanceof NoSshLoginError) {
      throw new Error(`${server.url} has no SSH login`);
    }
  }
}

/** Serve SSH until told to stop. */
async function run(argv: readonly string[], { print, until }: Surroundings): Promise<number> {
  const text = { type: "string" } as const;
  const { values } = parsed(() =>
    parseArgs({
      args: [...argv],
      options: {
        server: { ...text, short: "s" },
        id: text,
        keys: text,
        ca: text,
        bind: { ...text, default: BIND_ALL },
        port: { ...text, short: "p", default: String(GATEWAY_SSH_PORT) },
      },
    }),
  );
  const [url, gatewayId] = [needed("--server", values.server), needed("--id", values.id)];
  const [directory, wanted] = [needed("--keys", values.keys), portOf("--port", values.port)];
  const keys = loadKeys(directory);
  const server = new ServerClient({ url, gatewayId, key: keys.passKey, caFile: values.ca });
  await needsSshLogin(server, keys);
  const gateway = await startSshGateway({
    server,
    keys,
    bind: values.bind.replace(/^\[(.*)\]$/, "$1"),
    port: wanted,
  });
  print(`uterm gateway  ssh://${values.bind}:${gateway.port}  ->  ${server.url}`);
  print(`host key  ${keys.hostKeyFingerprint}`);
  try {
    await until();
  } finally {
    await gateway.close();
  }
  return 0;
}

async function runGateway([action, ...rest]: readonly string[], surroundings: Surroundings): Promise<number> {
  if (action === "init") {
    return init(rest, surroundings);
  }
  if (action === "run") {
    return run(rest, surroundings);
  }
  throw new UsageError("an action is needed: init or run");
}

export const GATEWAY: Command = { usage: GATEWAY_USAGE, run: runGateway };
