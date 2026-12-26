//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The WebSocket under a tunnel, from the end that has something to share. */

import { once } from "node:events";
import type { ClientRequest, IncomingMessage } from "node:http";
import type { Duplex } from "node:stream";
import { WebSocket } from "ws";
import { WS_OPEN_TIMEOUT } from "../defaults/index.ts";
import { decodeFrame, type TunnelFrame } from "../tunnel/index.ts";
import type { TunnelSocket } from "./client.ts";
import { reasonOf } from "./register.ts";

/** The longest message a server may send. */
const MAX_MESSAGE_BYTES = 1 << 20;

/** How many messages wait to be read before the server has to. */
const MAX_WAITING = 16;

/** How long the server may take over one message, and over its goodbye. */
const SEND_TIMEOUT_MS = 30_000;
const CLOSE_TIMEOUT_MS = 1000;

/** How often the server is asked whether it is still there: twice without an answer, and it is not. */
export const PING_INTERVAL_MS = 20_000;

/** The bytes of a message, whichever kind it is. */
export function bytesOf(message: Uint8Array | string): Uint8Array {
  return typeof message === "string" ? Buffer.from(message) : message;
}

/** The frame that `message` is, or nothing when it is none. */
export function frameOf(message: Uint8Array | string): TunnelFrame | undefined {
  const bytes = bytesOf(message);
  return bytes.length < 2 ? undefined : decodeFrame(bytes);
}

/** The connection of a tunnel over the network. */
export interface NodeTunnelSocket extends TunnelSocket {
  /** What the server said when it closed the connection, just as it was sent: often nothing. */
  whyEnded(): string;
}

/** What a read or a write says once the tunnel has ended. An end, and no fault. */
export class TunnelEnded extends Error {
  constructor() {
    super("the tunnel has ended");
    this.name = "EOFError";
  }
}

/**
 * Open the WebSocket at `url`.
 *
 * @param over The connection to its server, when there is one already.
 * @throws {Error} When the server does not take it, with its reason if it gives one, or `signal` aborts first.
 */
export async function connectTunnelSocket(
  url: string,
  headers: Record<string, string>,
  signal: AbortSignal,
  over?: Duplex,
): Promise<NodeTunnelSocket> {
  if (!/^wss?:\/\//.test(url)) {
    throw new Error("the server names no WebSocket for the tunnel");
  }
  signal.throwIfAborted();
  const ws = new WebSocket(url, {
    headers,
    handshakeTimeout: WS_OPEN_TIMEOUT * 1000,
    maxPayload: MAX_MESSAGE_BYTES,
    perMessageDeflate: false,
    // Said out loud, since the environment can lower the default.
    rejectUnauthorized: true,
    ...(over && { createConnection: () => over }),
  });
  ws.once("unexpected-response", (request: ClientRequest, answer: IncomingMessage) => {
    const late = setTimeout(() => request.destroy(), WS_OPEN_TIMEOUT * 1000);
    void reasonOf(answer)
      .catch(() => "")
      .then((reason) => {
        clearTimeout(late);
        request.destroy();
        ws.emit("error", new Error(reason || `Unexpected server response: ${answer.statusCode}`));
      });
  });
  let whyEnded = "";
  const closed = new Promise<void>((resolve) => {
    ws.once("close", (_code, reason) => {
      whyEnded = reason.toString("utf8");
      resolve();
    });
  });
  const waiting: (Uint8Array | string)[] = [];
  let wake: () => void = () => undefined;
  ws.on("message", (data: Buffer, binary: boolean) => {
    waiting.push(binary ? data : data.toString("utf8"));
    if (waiting.length >= MAX_WAITING) {
      ws.pause();
    }
    wake();
  });
  void closed.then(() => wake());
  try {
    await once(ws, "open", { signal });
  } catch (error) {
    // Its own complaint about being stopped here is nobody's concern.
    ws.on("error", () => undefined);
    ws.terminate();
    throw error;
  }
  // Followed by a close, which is what is waited for.
  ws.on("error", () => undefined);

  let answered = true;
  ws.on("pong", () => {
    answered = true;
  });
  const pings = setInterval(() => {
    if (!answered) {
      ws.terminate();
      return;
    }
    // While nobody reads what came, its answer waits behind that.
    answered = ws.isPaused;
    ws.ping();
  }, PING_INTERVAL_MS);
  void closed.then(() => clearInterval(pings));

  return {
    isOpen: () => ws.readyState === WebSocket.OPEN,
    whyEnded: () => whyEnded,
    async send(data) {
      const late = setTimeout(() => ws.terminate(), SEND_TIMEOUT_MS);
      try {
        await new Promise<void>((resolve, reject) => {
          ws.send(data, (error) => (error ? reject(new TunnelEnded()) : resolve()));
        });
      } finally {
        clearTimeout(late);
      }
    },
    async recv() {
      for (;;) {
        const message = waiting.shift();
        if (message !== undefined) {
          if (waiting.length < MAX_WAITING) {
            ws.resume();
          }
          return message;
        }
        if (ws.readyState === WebSocket.CLOSED) {
          throw new TunnelEnded();
        }
        await new Promise<void>((resolve) => {
          // Whatever comes, and the end.
          wake = resolve;
        });
      }
    },
    async close() {
      // Its answer to the close is behind what nobody reads any more.
      ws.resume();
      ws.close(1000);
      const late = setTimeout(() => ws.terminate(), CLOSE_TIMEOUT_MS);
      await closed;
      clearTimeout(late);
    },
  };
}
