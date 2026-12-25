//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm-ts proxy`: a telnet host in a browser.
 *
 * Port of the Python module `provide.uterm.cli`, its command `proxy`. Every
 * browser that opens the WebSocket has a connection of its own to the host.
 */

import { parseArgs } from "node:util";
import { BIND_ALL, PROXY_POLL_MS, PROXY_PORT, PROXY_WS_PATH } from "../defaults/index.ts";
import { dialTcp } from "../egress/index.ts";
import { telnetSocket } from "../server/connect/telnet.ts";
import { frontendFile, readBuild } from "../server/frontend-files.ts";
import { type ServedApp, serveApp } from "../server/node-http.ts";
import { terminalPage, type UiSettings } from "../server/page-html.ts";
import { type SocketHandler, WS_IDLE_TIMEOUT_S } from "../server/ws/connection.ts";
import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { getLogger } from "../telemetry/index.ts";
import { TelnetTransport } from "../transports/index.ts";
import { type Command, parsed, portOf, type Surroundings, UsageError } from "./command.ts";

export const PROXY_USAGE =
  "usage: uterm-ts proxy HOST PORT [--port PORT] [--bind ADDR] [--path PATH] [--frontend-dir DIR] [--transport telnet]";

/** Where the files of the frontend are. */
const ASSETS = "/static";

/** Read from the host at once, in bytes. */
const READ_BYTES = 4096;

/** How long the host may take over what was typed, in milliseconds. */
export const HOST_WRITE_TIMEOUT_MS = 20_000;

/** What a browser is told when the host does not answer: a fault, and not its own. */
const INTERNAL_ERROR = 1011;

/** A path a request can have, as it is written in a URL. */
const WS_PATH = /^\/(?!\/)[!-~]*$/;

/** What `argv` asks for. */
function optionsOf(argv: readonly string[]) {
  const text = { type: "string" } as const;
  const { values, positionals } = parsed(() =>
    parseArgs({
      args: [...argv],
      allowPositionals: true,
      options: {
        port: { ...text, short: "p", default: String(PROXY_PORT) },
        bind: { ...text, default: BIND_ALL },
        path: { ...text, default: PROXY_WS_PATH },
        transport: { ...text, default: "telnet" },
        "frontend-dir": text,
      },
    }),
  );
  const { bind, path, transport, "frontend-dir": frontendDir } = values;
  const [host, remotePort, ...more] = positionals;
  if (host === undefined || remotePort === undefined || more.length > 0) {
    throw new UsageError("a HOST and its PORT are needed");
  }
  if (!WS_PATH.test(path) || /[?#]/.test(path)) {
    throw new UsageError(
      `--path must start with one / and have no query, fragment or space, got ${JSON.stringify(path)}`,
    );
  }
  if (transport !== "telnet" && transport !== "ssh") {
    throw new UsageError(`--transport must be telnet or ssh, got ${JSON.stringify(transport)}`);
  }
  return {
    host,
    remotePort: portOf("PORT", remotePort, 1),
    port: portOf("--port", values.port),
    bind,
    path,
    transport,
    frontendDir,
  };
}

/** The conversation of one browser with the host. */
function toHost(host: string, port: number): SocketHandler {
  return async (browser, gone) => {
    // The browser leaving ends the connection, also one that is still being made.
    const left = new AbortController();
    const over = AbortSignal.any([left.signal, gone]);
    const remote = new TelnetTransport({
      connect: async (name, number, timeoutMs) => telnetSocket(await dialTcp(name, number, timeoutMs / 1000, over)),
    });
    const connected = remote.connect(host, port).then(
      () => true,
      () => false,
    );
    const typing = async () => {
      for (;;) {
        const typed = await browser.receive(WS_IDLE_TIMEOUT_S);
        if (typed === undefined || !(await connected)) {
          return;
        }
        if (typed !== "") {
          // One that takes nothing for that long is given up, as one that is gone.
          const stuck = setTimeout(() => left.abort(), HOST_WRITE_TIMEOUT_MS);
          await remote.send(Buffer.from(typed, "latin1")).finally(() => clearTimeout(stuck));
        }
      }
    };
    // The host may be gone before what was typed got there. That is noticed below.
    const typed = typing()
      .catch(() => undefined)
      .finally(() => left.abort());
    if (await connected) {
      const decoder = new TextDecoder("utf-8", { ignoreBOM: true });
      try {
        for (;;) {
          // As text, which is all the page renders.
          const shown = decoder.decode(await remote.receive(READ_BYTES, PROXY_POLL_MS), { stream: true });
          if (shown !== "") {
            await browser.sendText(shown);
          }
        }
      } catch {
        // Either of them is gone. If it is the host, the browser gets what is left.
        await browser.sendText(decoder.decode()).catch(() => undefined);
      }
      await remote.disconnect();
      browser.close(1000);
    } else {
      browser.close(INTERNAL_ERROR, "upstream connect failed");
    }
    await typed;
  };
}

/** What the browser reads: the page of a terminal, when there is a frontend, and its files. */
function pages(title: string, path: string, directory: string): (request: Request, at: string) => Response | undefined {
  const build = readBuild(directory, getLogger("provide.uterm.cli"));
  const page = terminalPage(title, ASSETS, path, SERVER_CONFIG_DEFAULTS.ui as UiSettings, build);
  if (page === undefined) {
    throw new Error(`no terminal page in ${directory}`);
  }
  return (request, at) => {
    const shown =
      at === "/"
        ? new Response(page, { headers: { "content-type": "text/html; charset=utf-8" } })
        : at.startsWith(`${ASSETS}/`)
          ? frontendFile(directory, at.slice(ASSETS.length + 1), request)
          : undefined;
    return shown !== undefined && request.method !== "GET" && request.method !== "HEAD"
      ? new Response(null, { status: 405, headers: { allow: "GET, HEAD" } })
      : shown;
  };
}

async function runProxy(argv: readonly string[], { print, until }: Surroundings): Promise<number> {
  const { host, remotePort, port, bind, path, transport, frontendDir } = optionsOf(argv);
  if (transport === "ssh") {
    // Refused before a browser waits for a login that cannot succeed.
    throw new Error("--transport ssh cannot log in: this command takes no SSH credentials");
  }
  const page = frontendDir === undefined ? undefined : pages(`uterm \u2014 ${host}:${remotePort}`, path, frontendDir);
  const conversation = toHost(host, remotePort);
  /** Where a request goes, written as a URL has it. */
  const at = ({ url }: Request) => new URL(url).pathname;
  const app: ServedApp = {
    start: async () => async () => undefined,
    handle: async (request) =>
      at(request) === new URL(`http://h${path}`).pathname
        ? new Response(null, { status: 426, headers: { upgrade: "websocket" } })
        : (page?.(request, at(request)) ?? new Response(null, { status: 404 })),
    upgrade: async (request) =>
      at(request) === new URL(`http://h${path}`).pathname ? conversation : new Response(null, { status: 404 }),
  };
  const running = await serveApp(app, {
    host: bind.replace(/^\[(.*)\]$/, "$1"),
    port,
    // To the host go bytes: those of a message, whichever kind it is.
    readMessage: (message) => Buffer.from(message as string).toString("latin1"),
  });
  print(`uterm proxy  telnet://${host}:${remotePort}  ->  ws://${bind}:${running.port}${path}`);
  if (page !== undefined) {
    print(`  terminal   http://${bind}:${running.port}/`);
  }
  await until();
  await running.close();
  return 0;
}

export const PROXY: Command = { usage: PROXY_USAGE, run: runProxy };
