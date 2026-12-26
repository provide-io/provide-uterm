//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts tunnel`: a local TCP port, for whoever has the link. */

import { once } from "node:events";
import { createServer, type Server } from "node:net";
import { parseArgs } from "node:util";
import { LOOPBACK } from "../defaults/index.ts";
import { shownOnTerminal, TcpForward } from "../tunnelclient/index.ts";
import { type Command, parsed, portOf, type Surroundings, UsageError } from "./command.ts";
import { howLong, planShare } from "./share.ts";
import {
  planned,
  serverEnded,
  serverOf,
  shareEnvironment,
  stopSignal,
  TUNNEL_OPTIONS,
  TUNNEL_USAGE,
  whenStopped,
  withTunnel,
} from "./tunnel-common.ts";

export const TUNNEL_COMMAND_USAGE = `usage: uterm-ts tunnel PORT ${TUNNEL_USAGE} [--display-name NAME]`;

/** Connections that wait for their turn. More are refused. */
const MAX_CONNECTIONS = 64;

/** What `argv` asks for. */
function optionsOf(argv: readonly string[]) {
  const { values, positionals } = parsed(() =>
    parseArgs({ args: [...argv], allowPositionals: true, options: TUNNEL_OPTIONS }),
  );
  const [port, ...more] = positionals;
  if (port === undefined || more.length > 0) {
    throw new UsageError("one PORT is needed");
  }
  const number = portOf("PORT", port, 1);
  return {
    port: number,
    server: serverOf(values.server),
    token: values.token,
    tokenFile: values["token-file"],
    displayName: values["display-name"] || `tcp:${number}`,
  };
}

/** Have `server` listen on `port` of this machine alone. */
export async function listenLocally(server: Server, port: number): Promise<void> {
  server.listen(port, LOOPBACK);
  await once(server, "listening");
}

async function runTunnel(argv: readonly string[], { env, print, until }: Surroundings): Promise<number> {
  const { port, server, displayName, ...credentials } = optionsOf(argv);
  let forward: TcpForward | undefined;
  const local = createServer({ allowHalfOpen: true, pauseOnConnect: true }, (socket) => {
    // Nobody is told of the port before there is a tunnel.
    if (forward === undefined) {
      socket.destroy();
    } else {
      forward.add(socket);
    }
  });
  local.maxConnections = MAX_CONNECTIONS;
  // Before there is a tunnel: a port in use must not leave one behind.
  await listenLocally(local, port);
  const stopped = stopSignal(until);
  try {
    await withTunnel(
      {
        ...credentials,
        env,
        stopped,
        request: { server, kind: "tcp", displayName, localPort: port, userAgent: "uterm-tunnel/1.0" },
      },
      (info) => ({
        ...planned(planShare({ server }, info, shareEnvironment(env))),
        shareUrl: typeof info.share_url === "string" ? shownOnTerminal(info.share_url) : "",
        goodFor: howLong(info),
      }),
      async (tunnel, { shareUrl, goodFor }) => {
        whenStopped(stopped, () => void tunnel.close());
        forward = new TcpForward(tunnel);
        await forward.run(port, () => {
          print(`Tunneling localhost:${port}...`);
          if (shareUrl !== "") {
            print(`  Share: ${shareUrl}`);
            goodFor.map(print);
          }
          print("\nConnected. Press Ctrl+C to stop.");
        });
        if (!stopped.aborted) {
          throw serverEnded(tunnel);
        }
      },
    );
  } finally {
    local.close();
  }
  return 0;
}

export const TUNNEL: Command = { usage: TUNNEL_COMMAND_USAGE, options: TUNNEL_OPTIONS, run: runTunnel };
