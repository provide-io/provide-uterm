//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * `uterm-ts listen`: a terminal on a server, for whoever has only telnet or SSH.
 *
 * Port of `_cmd_listen` in the Python module `provide.uterm.cli`. Each client
 * gets a WebSocket of its own to the terminal.
 */

import { readFileSync, statSync } from "node:fs";
import { parseArgs } from "node:util";
import { AuthorizedKeysFileResolver } from "../auth/index.ts";
import type { ColorMode } from "../colors/index.ts";
import { makeIdentity } from "../ctrlmsg/index.ts";
import { BIND_ALL, GATEWAY_TELNET_PORT } from "../defaults/index.ts";
import { displayUrl } from "../egress/index.ts";
import {
  COLOR_MODES,
  DEFAULT_GATEWAY_CONNECTIONS_PER_IP,
  deriveColormode,
  runGatewaySession,
  type SshConnectionHandler,
  startSshServer,
  TelnetGateway,
  type TextEncoding,
  verifyKeyPermissions,
  withColormode,
} from "../gateway/index.ts";
import { getLogger } from "../telemetry/index.ts";
import { type Command, parsed, portOf, type Surroundings, UsageError } from "./command.ts";

export const LISTEN_USAGE = [
  "usage: uterm-ts listen WS_URL [--port PORT] [--ssh-port PORT] [--bind ADDR] [--server-key FILE]",
  "    [--color-mode passthrough|256|16] [--text-encoding latin-1|cp437|utf-8] [--no-iac-negotiate]",
  "    [--authorized-keys FILE [--require-authorized-keys]]",
  "    [--allow-unauthenticated-ssh] [--allow-unauthenticated-telnet]",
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
        "ssh-port": { ...text, default: "0" },
        bind: { ...text, default: BIND_ALL },
        "server-key": text,
        "color-mode": { ...text, default: "passthrough" },
        "text-encoding": { ...text, default: "latin-1" },
        "no-iac-negotiate": flag,
        "authorized-keys": text,
        "require-authorized-keys": flag,
        "allow-unauthenticated-ssh": flag,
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
  const options = {
    url: terminalUrl(url),
    port: portOf("--port", values.port),
    sshPort: portOf("--ssh-port", values["ssh-port"]),
    bind: values.bind,
    serverKey: values["server-key"],
    colorMode,
    textEncoding,
    iacNegotiate: !values["no-iac-negotiate"],
    authorizedKeys: values["authorized-keys"],
    requireAuthorizedKeys: values["require-authorized-keys"],
    allowUnauthenticatedSsh: values["allow-unauthenticated-ssh"],
    allowUnauthenticatedTelnet: values["allow-unauthenticated-telnet"],
  };
  if (options.port === 0 && options.sshPort === 0) {
    throw new UsageError("at least one of --port and --ssh-port must not be 0");
  }
  if (options.requireAuthorizedKeys && options.authorizedKeys === undefined) {
    throw new UsageError("--require-authorized-keys needs --authorized-keys");
  }
  return options;
}

type Options = ReturnType<typeof optionsOf>;

/** What is stopped at the end, and what is said of it at the start. */
interface Listener {
  banner: string;
  close(): Promise<void>;
}

/** The key in `path`, which nobody but its owner may be able to read. */
function hostKeyOf(path: string): string {
  const { mode, uid } = statSync(path);
  verifyKeyPermissions(path, { mode: mode & 0o777, uid }, process.getuid?.());
  return readFileSync(path, "utf8");
}

async function telnetListener(options: Options, host: string): Promise<Listener> {
  const { url, bind, port, colorMode, textEncoding } = options;
  const gateway = new TelnetGateway({
    iacNegotiate: options.iacNegotiate,
    allowUnauthenticated: options.allowUnauthenticatedTelnet,
    serve: (client, { colormode }) =>
      runGatewaySession(client, withColormode(url, colormode), { colorMode, textEncoding }),
  });
  const running = await gateway.start(host, port);
  return {
    banner: `uterm listen  telnet://${bind}:${port}  ->  ${displayUrl(url)}`,
    close: () => running.close(),
  };
}

async function sshListener(options: Options, host: string): Promise<Listener> {
  const { url, bind, sshPort, serverKey, authorizedKeys, requireAuthorizedKeys, colorMode, textEncoding } = options;
  const serve: SshConnectionHandler = async (reader, writer, { identity }, { term, env }) => {
    await runGatewaySession(
      {
        read: async () => {
          const typed = await reader.read();
          return typed.length === 0 ? undefined : typed;
        },
        write: async (data) => {
          writer.write(data);
          await writer.drain();
        },
      },
      withColormode(url, deriveColormode(term, env)),
      {
        colorMode,
        textEncoding,
        identity:
          identity &&
          makeIdentity(identity.subject, {
            claims: identity.claims,
            fingerprint: identity.fingerprint,
            transport: "ssh",
          }),
      },
    );
    writer.close();
  };
  const running = await startSshServer(serve, {
    host,
    port: sshPort,
    allowUnauthenticated: options.allowUnauthenticatedSsh,
    maxConnectionsPerIp: DEFAULT_GATEWAY_CONNECTIONS_PER_IP,
    requireIdentity: requireAuthorizedKeys,
    ...(serverKey === undefined ? {} : { hostKey: hostKeyOf(serverKey) }),
    ...(authorizedKeys === undefined ? {} : { keyResolver: new AuthorizedKeysFileResolver(authorizedKeys) }),
    onEvent: (event, detail) => getLogger("provide.uterm.gateway").info(detail, `ssh_${event}`),
  });
  const keys =
    authorizedKeys === undefined
      ? ""
      : `   [pubkey: ${authorizedKeys} (${requireAuthorizedKeys ? "required" : "optional"})]`;
  return {
    banner: `uterm listen  ssh://${bind}:${sshPort}     ->  ${displayUrl(url)}${keys}`,
    close: () => running.close(),
  };
}

async function runListen(argv: readonly string[], { print, until }: Surroundings): Promise<number> {
  const options = optionsOf(argv);
  const host = options.bind.replace(/^\[(.*)\]$/, "$1");
  const listeners: Listener[] = [];
  try {
    if (options.port !== 0) {
      listeners.push(await telnetListener(options, host));
    }
    if (options.sshPort !== 0) {
      listeners.push(await sshListener(options, host));
    }
    // Only once there is all that was asked for.
    for (const { banner } of listeners) {
      print(banner);
    }
    await until();
  } finally {
    await Promise.all(listeners.map((listener) => listener.close()));
  }
  return 0;
}

export const LISTEN: Command = { usage: LISTEN_USAGE, run: runListen };
