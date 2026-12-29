//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** `uterm-ts watch`: the HTTP traffic of a tunnel, in a terminal. */

import { parseArgs } from "node:util";
import { DEFAULT_MESSAGE_BYTES, MAX_MESSAGE_BYTES, messageByteLimit } from "../client/message-limit.ts";
import {
  bytesOf,
  connectTunnelSocket,
  isServerUrl,
  type NodeTunnelSocket,
  TunnelEnded,
} from "../tunnelclient/index.ts";
import { type Command, type Console, parsed, type Surroundings, UsageError } from "./command.ts";
import { resolveToken } from "./share.ts";
import { shareEnvironment, stopSignal, TUNNEL_OPTIONS, whenStopped, whyEnded } from "./tunnel-common.ts";
import { extractTunnelId } from "./watch.ts";
import { HttpFrames, type Key, LAYOUTS, type Layout, WatchModel } from "./watch-model.ts";
import { render } from "./watch-view.ts";

export const WATCH_USAGE = [
  "usage: uterm-ts watch TUNNEL [--server URL] [--layout horizontal|vertical|modal]",
  "    [--token TOKEN] [--token-file FILE] [--max-message-bytes N]",
].join("\n");

const { "display-name": _, ...SERVER_OPTIONS } = TUNNEL_OPTIONS;
const OPTIONS = {
  ...SERVER_OPTIONS,
  layout: { type: "string", default: LAYOUTS[0] },
  "max-message-bytes": { type: "string", default: String(DEFAULT_MESSAGE_BYTES) },
} as const;

/** The other screen, no cursor and no wrapping; and what was there before. */
const ENTER = "\x1b[?1049h\x1b[?25l\x1b[?7l";
const LEAVE = "\x1b[?7h\x1b[?25h\x1b[?1049l";

/** A key, or a whole sequence of a terminal, so that no part of one is taken for a key. */
const KEYSTROKE = /\x1b\[[^@-~]*(?:[@-~]|$)|\x1bO[\s\S]?|[\s\S]/g;

const KEYS: Readonly<Record<string, Key>> = {
  q: "quit",
  "\x03": "quit",
  l: "layout",
  f: "filter",
  k: "up",
  "\x1b[A": "up",
  "\x1bOA": "up",
  j: "down",
  "\x1b[B": "down",
  "\x1bOB": "down",
  "\r": "enter",
  "\n": "enter",
  "\x1b": "escape",
};

/** The keys in what a terminal sent at once. */
export function keysOf(typed: string): Key[] {
  return (typed.match(KEYSTROKE) ?? []).flatMap((stroke) => KEYS[stroke] ?? []);
}

/** Hosts that are this machine. */
const THIS_MACHINE = /^(?:localhost|127(?:\.\d+){3}|\[::1\])$/;

/** What is watched, and as whom. */
export interface WatchTarget {
  id: string;
  /** The WebSocket of a viewer. */
  url: string;
  layout: Layout;
  maxMessageBytes: number;
  token: string | undefined;
}

/** What `argv` asks for. */
export function targetOf(argv: readonly string[], env: Surroundings["env"]): WatchTarget {
  const { values, positionals } = parsed(() =>
    parseArgs({ args: [...argv], allowPositionals: true, options: OPTIONS }),
  );
  const [tunnel, ...more] = positionals;
  if (tunnel === undefined || more.length > 0) {
    throw new UsageError("one TUNNEL is needed");
  }
  const layout = LAYOUTS.find((one) => one === values.layout);
  if (layout === undefined) {
    throw new UsageError(`--layout must be one of ${LAYOUTS.join(", ")}, got ${JSON.stringify(values.layout)}`);
  }
  const size = values["max-message-bytes"];
  let maxMessageBytes: number;
  try {
    maxMessageBytes = messageByteLimit({ maxMessageBytes: /^\d+$/.test(size) ? Number(size) : Number.NaN });
  } catch {
    throw new UsageError(`--max-message-bytes must be an integer from 1 to ${MAX_MESSAGE_BYTES}`);
  }
  const id = extractTunnelId(tunnel);
  // It becomes a part of a URL.
  if (!/^[\w-]+$/.test(id)) {
    throw new UsageError("TUNNEL names no tunnel");
  }
  const link = URL.canParse(tunnel) ? new URL(tunnel) : undefined;
  const server = values.server || link?.origin;
  if (server === undefined) {
    throw new UsageError("--server is needed with the ID of a tunnel");
  }
  if (!isServerUrl(server)) {
    throw new UsageError("the server must be an http:// or https:// URL without credentials, query or fragment");
  }
  const { token, "token-file": tokenFile } = values;
  // A link may be anybody's. It gets this user's own token only when the user says so.
  const trusted = values.server || token || tokenFile || THIS_MACHINE.test((link as URL).hostname);
  return {
    id,
    url: `${server.replace(/\/+$/, "").replace(/^http(s?)/i, (_, tls: string) => `ws${tls.toLowerCase()}`)}/ws/browser/${id}/term`,
    layout,
    maxMessageBytes,
    token: trusted ? resolveToken({ server, token, tokenFile }, shareEnvironment(env)) : undefined,
  };
}

/** Draws a model on a terminal, and never faster than that takes it. */
function painter({ output }: Console, model: WatchModel): () => void {
  let drawing = false;
  let again = false;
  const draw = (): void => {
    if (drawing) {
      again = true;
      return;
    }
    drawing = true;
    again = false;
    model.columns = output.columns;
    model.rows = output.rows;
    const lines = render(model).map((line) => `${line}\x1b[K`);
    output.write(`\x1b[H${lines.join("\r\n")}\x1b[J`, () => {
      drawing = false;
      if (again && !model.over) {
        draw();
      }
    });
  };
  return draw;
}

/** Follow the tunnel until it or the watching ends. */
async function follow(target: WatchTarget, model: WatchModel, draw: () => void, stop: AbortSignal) {
  const { url, token, maxMessageBytes } = target;
  const http = new HttpFrames();
  let socket: NodeTunnelSocket | undefined;
  try {
    const headers: Record<string, string> = token ? { Authorization: `Bearer ${token}` } : {};
    const opened = await connectTunnelSocket(url, headers, stop, undefined, { maxMessageBytes });
    socket = opened;
    try {
      whenStopped(stop, () => void opened.close());
      model.connected = true;
      draw();
      for (;;) {
        const message = await opened.recv();
        for (const frame of http.read(Buffer.from(bytesOf(message)).toString("utf8"))) {
          model.frame(frame);
        }
        draw();
      }
    } finally {
      await opened.close();
    }
  } catch (error) {
    // Whoever watches still wants to look at what there was.
    model.connected = false;
    model.trouble = error instanceof TunnelEnded && socket ? whyEnded(socket) : (error as Error).message;
    draw();
  }
}

async function runWatch(argv: readonly string[], { env, terminal, until }: Surroundings): Promise<number> {
  const target = targetOf(argv, env);
  const console = terminal();
  const { input, output } = console;
  if (!input.isTTY || !output.isTTY) {
    throw new Error("this has to be started in a terminal");
  }
  const model = new WatchModel(target.id, target.layout);
  const stop = new AbortController();
  whenStopped(stopSignal(until), () => stop.abort());
  const draw = painter(console, model);
  const gone = () => stop.abort();
  const typed = (data: Buffer) => {
    for (const key of keysOf(data.toString("latin1"))) {
      model.key(key);
    }
    if (model.over) {
      stop.abort();
    } else {
      draw();
    }
  };
  input.setRawMode(true);
  output.write(ENTER);
  input.on("data", typed).once("end", gone).once("error", gone);
  output.on("resize", draw);
  try {
    draw();
    const ended = new Promise<void>((resolve) => {
      whenStopped(stop.signal, resolve);
    });
    await Promise.all([ended, follow(target, model, draw, stop.signal)]);
  } finally {
    model.over = true;
    output.off("resize", draw);
    input.off("data", typed).off("end", gone).off("error", gone);
    input.setRawMode(false);
    input.pause();
    await new Promise<void>((resolve) => {
      output.write(LEAVE, () => resolve());
    });
  }
  return 0;
}

export const WATCH: Command = { usage: WATCH_USAGE, options: OPTIONS, run: runWatch };
