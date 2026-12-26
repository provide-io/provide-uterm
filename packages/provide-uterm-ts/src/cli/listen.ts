//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm-ts listen`: a terminal on a server, for whoever has only telnet.
 *
 * Port of `_cmd_listen` in the Python module `provide.uterm.cli`. Each client
 * gets a WebSocket of its own to the terminal.
 */

import { parseArgs } from "node:util";
import type { ColorMode } from "../colors/index.ts";
import { BIND_ALL, GATEWAY_TELNET_PORT } from "../defaults/index.ts";
import { displayUrl } from "../egress/index.ts";
import { COLOR_MODES, runGatewaySession, TelnetGateway, type TextEncoding, withColormode } from "../gateway/index.ts";
import { type Command, parsed, portOf, type Surroundings, UsageError } from "./command.ts";

export const LISTEN_USAGE = [
  "usage: uterm-ts listen WS_URL [--port PORT] [--bind ADDR]",
  "    [--color-mode passthrough|256|16] [--text-encoding latin-1|cp437|utf-8] [--no-iac-negotiate]",
  "    [--allow-unauthenticated-telnet]",
].join("\n");

/** The encodings of an upstream, under each of the names Python has for them. */
const ENCODINGS: ReadonlyMap<string, TextEncoding> = new Map([
  ...["latin-1", "latin1", "l1", "iso-8859-1", "iso8859-1"].map((name) => [name, "latin-1"] as const),
  ...["cp437", "437", "ibm437"].map((name) => [name, "cp437"] as const),
  ...["utf-8", "utf8"].map((name) => [name, "utf-8"] as const),
]);

/** The URL of a terminal, which is not quoted when it is none: a credential may be in it. */
function terminalUrl(text: string): string {
  const url = URL.canParse(text) ? new URL(text) : undefined;
  if ((url?.protocol !== "ws:" && url?.protocol !== "wss:") || text.includes("#")) {
    throw new UsageError("WS_URL must be a ws:// or wss:// URL without a fragment");
  }
  return text;
}

/** What `argv` asks for. */
function optionsOf(argv: readonly string[]) {
  const text = { type: "string" } as const;
  const flag = { type: "boolean", default: false } as const;
  const { values, positionals } = parsed(() =>
    parseArgs({
      args: [...argv],
      allowPositionals: true,
      options: {
        port: { ...text, short: "p", default: String(GATEWAY_TELNET_PORT) },
        bind: { ...text, default: BIND_ALL },
        "color-mode": { ...text, default: "passthrough" },
        "text-encoding": { ...text, default: "latin-1" },
        "no-iac-negotiate": flag,
        "allow-unauthenticated-telnet": flag,
      },
    }),
  );
  const [url, ...more] = positionals;
  if (url === undefined || more.length > 0) {
    throw new UsageError("one WS_URL is needed");
  }
  const colorMode = values["color-mode"] as ColorMode;
  if (!COLOR_MODES.includes(colorMode)) {
    throw new UsageError(`--color-mode must be ${COLOR_MODES.join(", ")}, got ${JSON.stringify(colorMode)}`);
  }
  const textEncoding = ENCODINGS.get(values["text-encoding"].toLowerCase().replaceAll("_", "-"));
  if (textEncoding === undefined) {
    throw new UsageError(
      `--text-encoding must be latin-1, cp437 or utf-8, got ${JSON.stringify(values["text-encoding"])}`,
    );
  }
  return {
    url: terminalUrl(url),
    port: portOf("--port", values.port, 1),
    bind: values.bind,
    colorMode,
    textEncoding,
    iacNegotiate: !values["no-iac-negotiate"],
    allowUnauthenticated: values["allow-unauthenticated-telnet"],
  };
}

async function runListen(argv: readonly string[], { print, until }: Surroundings): Promise<number> {
  const { url, bind, port, colorMode, textEncoding, ...options } = optionsOf(argv);
  const gateway = new TelnetGateway({
    ...options,
    serve: (client, { colormode }) =>
      runGatewaySession(client, withColormode(url, colormode), { colorMode, textEncoding }),
  });
  const running = await gateway.start(bind.replace(/^\[(.*)\]$/, "$1"), port);
  print(`uterm listen  telnet://${bind}:${port}  ->  ${displayUrl(url)}`);
  try {
    await until();
  } finally {
    await running.close();
  }
  return 0;
}

export const LISTEN: Command = { usage: LISTEN_USAGE, run: runListen };
