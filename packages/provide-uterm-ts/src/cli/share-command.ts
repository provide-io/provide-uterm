//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts share`: this terminal, or one of its own for a program, for whoever has the link. */

import { parseArgs } from "node:util";
import { CHANNEL_DATA, encodeFrame, FLAG_EOF } from "../tunnel/index.ts";
import { bytesOf, type NodeTunnelSocket, shownOnTerminal, type TunnelSocket } from "../tunnelclient/index.ts";
import { type Command, parsed, type Surroundings, UsageError } from "./command.ts";
import { bridgeLoop, planShare, resolveDisplayName, type ShareArgs } from "./share.ts";
import { LocalTerminal, programOf, type SharedTerminal, spawnTerminal } from "./terminals.ts";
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

export const SHARE_USAGE = [
  `usage: uterm-ts share ${TUNNEL_USAGE} [--display-name NAME] [--attach]`,
  "    [--] [CMD ...]",
].join("\n");

const OPTIONS = { ...TUNNEL_OPTIONS, attach: { type: "boolean", default: false } } as const;

/** How long the last output has to be sent once sharing is stopped: the server may take nothing any more. */
const LAST_OUTPUT_MS = 1000;

/** What `argv` asks for. */
function optionsOf(argv: readonly string[]) {
  const { values, positionals } = parsed(() =>
    parseArgs({ args: [...argv], allowPositionals: true, options: OPTIONS }),
  );
  if (values.attach && positionals.length > 0) {
    throw new UsageError("--attach shares this terminal and takes no command");
  }
  return {
    server: serverOf(values.server),
    token: values.token,
    tokenFile: values["token-file"],
    displayName: values["display-name"],
    attach: values.attach,
    cmd: positionals,
  } satisfies ShareArgs;
}

/** Share `terminal` until it ends, or the tunnel does. True when it was the tunnel. */
async function carry(tunnel: TunnelSocket, terminal: SharedTerminal, isAttach: boolean): Promise<boolean> {
  const lost = await bridgeLoop(
    terminal,
    (frame) => tunnel.send(frame),
    async () => bytesOf(await tunnel.recv()),
    { isAttach },
  );
  if (!lost) {
    // The server may have gone as well by now.
    await Promise.allSettled([tunnel.send(encodeFrame(CHANNEL_DATA, new Uint8Array(), FLAG_EOF))]);
  }
  return lost;
}

async function runShare(argv: readonly string[], { env, print, terminal, until }: Surroundings): Promise<number> {
  const args = optionsOf(argv);
  // Before there is a tunnel: without a terminal there is nothing to share.
  const here = args.attach ? terminal() : undefined;
  if (here !== undefined && here.input.isTTY !== true) {
    throw new Error("standard input is no terminal");
  }
  const program = here === undefined ? programOf(args.cmd, env) : undefined;
  const environment = shareEnvironment(env);
  const stopped = stopSignal(until);
  let lost: NodeTunnelSocket | undefined;
  await withTunnel(
    {
      ...args,
      env,
      stopped,
      request: {
        server: args.server,
        kind: "terminal",
        displayName: resolveDisplayName(args, environment),
        userAgent: "uterm-share/1.0",
      },
    },
    (info) => planned(planShare(args, info, environment)),
    async (tunnel, plan) => {
      for (const line of plan.output) {
        print(shownOnTerminal(line));
      }
      let late: NodeJS.Timeout | undefined;
      const stop = () => {
        late ??= setTimeout(() => void tunnel.close(), LAST_OUTPUT_MS);
      };
      let shared: SharedTerminal;
      if (here === undefined) {
        shared = await spawnTerminal(program as [string, ...string[]], env);
      } else {
        const local = new LocalTerminal(here.input, here.output, stop);
        local.start();
        shared = local;
      }
      const forget = whenStopped(stopped, () => {
        stop();
        void shared.close();
      });
      try {
        if ((await carry(tunnel, shared, args.attach)) && late === undefined) {
          lost = tunnel;
        }
      } finally {
        forget();
        clearTimeout(late);
        await shared.close();
      }
    },
  );
  if (lost !== undefined) {
    throw serverEnded(lost);
  }
  return 0;
}

export const SHARE: Command = { usage: SHARE_USAGE, options: OPTIONS, run: runShare };
