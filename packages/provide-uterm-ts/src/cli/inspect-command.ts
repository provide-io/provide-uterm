//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts inspect`: the HTTP traffic of a local port, for whoever has the link. */

import type { AddressInfo } from "node:net";
import { parseArgs } from "node:util";
import { InspectProxy, InterceptGate, type NodeTunnelSocket, shownOnTerminal } from "../tunnelclient/index.ts";
import { type Command, parsed, portOf, type Surroundings, UsageError } from "./command.ts";
import {
  DEFAULT_INTERCEPT_TIMEOUT_ACTION,
  DEFAULT_INTERCEPT_TIMEOUT_S,
  type InspectArgs,
  inspectDisplayName,
  planInspect,
} from "./inspect.ts";
import { listenLocally } from "./tunnel-command.ts";
import {
  planned,
  serverEnded,
  serverOf,
  stopSignal,
  TUNNEL_OPTIONS,
  TUNNEL_USAGE,
  whenStopped,
  withTunnel,
} from "./tunnel-common.ts";

export const INSPECT_USAGE = [
  `usage: uterm-ts inspect PORT ${TUNNEL_USAGE} [--display-name NAME]`,
  "    [--listen-port PORT] [--intercept] [--intercept-timeout SECONDS]",
  "    [--intercept-timeout-action forward|drop]",
].join("\n");

/** The longest a request can be held, in seconds. */
const MAX_INTERCEPT_TIMEOUT_S = 86_400;

/** What `argv` asks for. */
function optionsOf(argv: readonly string[]) {
  const text = { type: "string" } as const;
  const { values, positionals } = parsed(() =>
    parseArgs({
      args: [...argv],
      allowPositionals: true,
      options: {
        ...TUNNEL_OPTIONS,
        "listen-port": { ...text, default: "0" },
        intercept: { type: "boolean", default: false },
        "intercept-timeout": { ...text, default: String(DEFAULT_INTERCEPT_TIMEOUT_S) },
        "intercept-timeout-action": { ...text, default: DEFAULT_INTERCEPT_TIMEOUT_ACTION },
      },
    }),
  );
  const [port, ...more] = positionals;
  if (port === undefined || more.length > 0) {
    throw new UsageError("one PORT is needed");
  }
  const timeout = values["intercept-timeout"];
  if (!/^\d+(\.\d+)?$/.test(timeout) || Number(timeout) < 1 || Number(timeout) > MAX_INTERCEPT_TIMEOUT_S) {
    throw new UsageError(
      `--intercept-timeout must be a number of seconds from 1 to ${MAX_INTERCEPT_TIMEOUT_S}, got ${JSON.stringify(timeout)}`,
    );
  }
  const action = values["intercept-timeout-action"];
  if (action !== "forward" && action !== "drop") {
    throw new UsageError(`--intercept-timeout-action must be forward or drop, got ${JSON.stringify(action)}`);
  }
  return {
    port: portOf("PORT", port, 1),
    server: serverOf(values.server),
    token: values.token,
    tokenFile: values["token-file"],
    displayName: values["display-name"],
    listenPort: portOf("--listen-port", values["listen-port"]),
    intercept: values.intercept,
    interceptTimeout: Number(timeout),
    interceptTimeoutAction: action,
  } satisfies InspectArgs & Record<string, unknown>;
}

async function runInspect(argv: readonly string[], { env, print, say, until }: Surroundings): Promise<number> {
  const args = optionsOf(argv);
  const { port, server } = args;
  const stopped = stopSignal(until);
  let lost: NodeTunnelSocket | undefined;
  await withTunnel(
    {
      ...args,
      env,
      stopped,
      request: {
        server,
        kind: "http",
        displayName: inspectDisplayName(args),
        localPort: port,
        userAgent: "uterm-inspect/1.0",
      },
    },
    (info) => planned(planInspect(args, info)),
    async (tunnel, plan) => {
      const gate = new InterceptGate(args.interceptTimeout, args.interceptTimeoutAction);
      gate.enabled = args.intercept;
      const proxy = new InspectProxy(tunnel, gate, port, say);
      const local = proxy.server();
      await listenLocally(local, args.listenPort);
      try {
        await proxy.open();
        for (const line of plan.output) {
          print(line.split("\n").map(shownOnTerminal).join("\n"));
        }
        // The reference never says which port it took. With what it says of each request.
        say(`proxy listening on http://localhost:${(local.address() as AddressInfo).port}`);
        whenStopped(stopped, () => void tunnel.close());
        await proxy.receive();
        lost = stopped.aborted ? undefined : tunnel;
      } finally {
        local.close();
        local.closeAllConnections();
      }
    },
  );
  if (lost !== undefined) {
    throw serverEnded(lost);
  }
  return 0;
}

export const INSPECT: Command = { usage: INSPECT_USAGE, run: runInspect };
