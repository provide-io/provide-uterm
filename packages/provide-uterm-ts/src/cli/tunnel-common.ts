//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the commands that go through a tunnel server share: their options, and how they get a tunnel. */

import { readFileSync } from "node:fs";
import { homedir, hostname, userInfo } from "node:os";
import { tokenFile } from "../defaults/index.ts";
import {
  connectTunnelSocket,
  createTunnel,
  type NodeTunnelSocket,
  shownOnTerminal,
  type TunnelRequest,
} from "../tunnelclient/index.ts";
import { type Surroundings, UsageError } from "./command.ts";
import { resolveToken, type ShareEnvironment } from "./share.ts";

/** The options they all have, as `parseArgs` takes them. */
export const TUNNEL_OPTIONS = {
  server: { type: "string", short: "s" },
  token: { type: "string" },
  "token-file": { type: "string" },
  "display-name": { type: "string" },
} as const;

/** How a usage line names them. */
export const TUNNEL_USAGE = "--server URL [--token TOKEN] [--token-file FILE]";

/** The names a user may go by, in the order Python's `getpass.getuser` looks. */
const USER_NAMES = ["LOGNAME", "USER", "LNAME", "USERNAME"];

/** Of a token file. A longer one is something else. */
const MAX_TOKEN_CHARS = 64 * 1024;

/** What `env` and this machine say of whoever started the command. */
export function shareEnvironment(env: Surroundings["env"]): ShareEnvironment {
  return {
    defaultTokenFile: tokenFile(),
    readTokenFile(path) {
      try {
        return readFileSync(path.replace(/^~(?=\/|$)/, homedir()), "utf8").slice(0, MAX_TOKEN_CHARS);
      } catch {
        return undefined;
      }
    },
    getUser: () => USER_NAMES.map((name) => env[name]).find((name) => name) ?? userInfo().username,
    hostname,
  };
}

/** The server that was named: there is none by default. */
export function serverOf(server: string | undefined): string {
  if (server === undefined || server === "") {
    throw new UsageError("--server is needed");
  }
  return server;
}

/** What a command wants of the server, and what it does with it. */
export interface TunnelWork {
  request: Omit<TunnelRequest, "token">;
  token: string | undefined;
  tokenFile: string | undefined;
  env: Surroundings["env"];
  /** Aborted when the command is stopped. */
  stopped: AbortSignal;
}

/** What is made of a server's answer: where the tunnel is, and what is shown there. */
export interface TunnelPlan {
  wsEndpoint: string;
  workerToken: string;
}

/**
 * The plan that was made of an answer.
 *
 * @throws {Error} When there is none, because the answer names no tunnel.
 */
export function planned<T extends { ok: true } | { ok: false; error: string }>(plan: T): Extract<T, { ok: true }> {
  if (!plan.ok) {
    throw new Error(plan.error.replace(/^error: /, ""));
  }
  return plan as Extract<T, { ok: true }>;
}

/**
 * Register a tunnel, open it, and use it.
 *
 * Neither when the command is stopped before there is one.
 */
export async function withTunnel<T extends TunnelPlan>(
  work: TunnelWork,
  planOf: (info: Record<string, unknown>) => T,
  use: (tunnel: NodeTunnelSocket, plan: T) => Promise<void>,
): Promise<void> {
  const { request, stopped, token, tokenFile: file, env } = work;
  let plan: T;
  let tunnel: NodeTunnelSocket;
  try {
    const bearer = resolveToken({ server: request.server, token, tokenFile: file }, shareEnvironment(env));
    plan = planOf(await createTunnel({ ...request, token: bearer }, stopped));
    const headers: Record<string, string> =
      plan.workerToken === "" ? {} : { Authorization: `Bearer ${plan.workerToken}` };
    tunnel = await connectTunnelSocket(plan.wsEndpoint, headers, stopped);
  } catch (error) {
    if (stopped.aborted) {
      return;
    }
    throw error;
  }
  try {
    await use(tunnel, plan);
  } finally {
    await tunnel.close();
  }
}

/** A signal that is aborted when it is time to stop. */
export function stopSignal(until: Surroundings["until"]): AbortSignal {
  const stop = new AbortController();
  void until().then(() => stop.abort());
  return stop.signal;
}

/**
 * Do `act` when the command is stopped, at once if it is already.
 *
 * @returns What makes that not happen any more.
 */
export function whenStopped(stopped: AbortSignal, act: () => void): () => void {
  if (stopped.aborted) {
    act();
  }
  stopped.addEventListener("abort", act);
  return () => stopped.removeEventListener("abort", act);
}

/** What the server said when it ended `tunnel`, as it can be shown: it is not this program that has written it. */
export const whyEnded = (tunnel: NodeTunnelSocket): string => shownOnTerminal(tunnel.whyEnded()).trim();

/** What is said of a tunnel that nobody here has ended. */
export function serverEnded(tunnel: NodeTunnelSocket): Error {
  const why = whyEnded(tunnel);
  return new Error(`the server has ended the tunnel${why === "" ? "" : `: ${why}`}`);
}
