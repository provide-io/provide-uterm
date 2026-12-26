//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A WebSocket to a session's endpoint. */

import { once } from "node:events";
import type { IncomingMessage } from "node:http";
import { WebSocket } from "ws";
import { ConnectorRefusedError, type WsConnectorSocket, type WsFrame, WsReadTimeout } from "../../connectors/index.ts";
import { WS_OPEN_TIMEOUT } from "../../defaults/index.ts";
import { secure } from "../../egress/tls.ts";
import { keepAlive } from "../../transports/keep-alive.ts";
import { within } from "./byte-reader.ts";
import { dialTarget, type TargetPolicy } from "./dial-target.ts";

/** The longest message an endpoint may send. */
const MAX_MESSAGE_BYTES = 1_048_576;

/** How much may wait for the session before the endpoint has to. */
const MAX_WAITING_BYTES = 1_048_576;

/** How long a read waits. */
const READ_TIMEOUT_MS = 100;

/** How long the endpoint has to say goodbye. */
const CLOSE_TIMEOUT_MS = 1000;

/** What an endpoint answers that it will answer again. */
const FINAL_STATUSES: ReadonlySet<number | undefined> = new Set([401, 403, 404]);

const PORTS = { "ws:": 80, "wss:": 443 } as const;

/** What has come and nobody has read. */
class Inbox {
  readonly #socket: WebSocket;
  readonly #frames: { frame: WsFrame; size: number }[] = [];
  #waiting = 0;
  #wake: () => void = () => undefined;

  constructor(socket: WebSocket) {
    this.#socket = socket;
    socket.on("message", (data: Buffer, binary) => {
      this.#frames.push({
        frame: binary ? { binary, data } : { binary, data: data.toString("utf8") },
        size: data.length,
      });
      this.#waiting += data.length;
      if (this.#waiting > MAX_WAITING_BYTES) {
        socket.pause();
      }
      this.#wake();
    });
    socket.on("close", () => this.#wake());
  }

  /** Forget what has come: the session is over. */
  drop(): void {
    this.#frames.length = 0;
  }

  async take(): Promise<WsFrame> {
    if (this.#frames.length === 0 && this.#socket.readyState !== WebSocket.CLOSED) {
      const woken = new Promise<void>((resolve) => {
        this.#wake = resolve;
      });
      await within(woken, READ_TIMEOUT_MS);
    }
    const next = this.#frames.shift();
    if (next !== undefined) {
      this.#waiting -= next.size;
      this.#socket.resume();
      return next.frame;
    }
    if (this.#socket.readyState === WebSocket.CLOSED) {
      throw new Error("the endpoint has gone");
    }
    throw new WsReadTimeout();
  }
}

/** Settles when the endpoint has agreed to talk. */
function opened(socket: WebSocket): Promise<void> {
  return new Promise((resolve, reject) => {
    socket.once("open", resolve);
    // Stays for as long as the socket: one that breaks says so, and then closes.
    socket.on("error", reject);
    socket.once("unexpected-response", (_request, response: IncomingMessage) => {
      const status = response.statusCode as number;
      // Not followed, and not where it leads: that is the endpoint's to choose.
      const why =
        status >= 300 && status < 400 ? "WebSocket upgrade redirect refused" : "server rejected WebSocket connection";
      const said = `${why}: HTTP ${status}`;
      reject(FINAL_STATUSES.has(status) ? new ConnectorRefusedError(said) : new Error(said));
    });
  });
}

/**
 * Open a WebSocket to `url`, if `policy` lets it go there.
 *
 * @throws {EgressBlockedError} When it does not.
 * @throws {ConnectorRefusedError} When the endpoint will not have us.
 */
export async function connectWebSocket(url: string, policy: TargetPolicy): Promise<WsConnectorSocket> {
  const { hostname, port, protocol } = new URL(url);
  const host = hostname.replace(/^\[|\]$/g, "");
  const tcp = await dialTarget(host, Number(port || PORTS[protocol as keyof typeof PORTS]), WS_OPEN_TIMEOUT, policy);
  // What is wrong with it is told by whatever is being done over it.
  tcp.on("error", () => undefined);
  const address = tcp.remoteAddress;
  let late = false;
  const deadline = setTimeout(() => {
    late = true;
    tcp.destroy();
  }, WS_OPEN_TIMEOUT * 1000);
  try {
    const connection = protocol === "wss:" ? await secure(tcp, { host }) : tcp;
    const socket = new WebSocket(url, { createConnection: () => connection, maxPayload: MAX_MESSAGE_BYTES });
    const inbox = new Inbox(socket);
    await opened(socket);
    keepAlive(socket);
    return {
      receive: () => inbox.take(),
      send: (data) =>
        new Promise((resolve, reject) => {
          socket.send(data, (error) => (error ? reject(error) : resolve()));
        }),
      close: async () => {
        if (socket.readyState !== WebSocket.CLOSED) {
          // Nothing reads any more, and an answer behind what is unread would never come.
          socket.resume();
          socket.close();
          await within(once(socket, "close"), CLOSE_TIMEOUT_MS);
          tcp.destroy();
          inbox.drop();
        }
      },
      peerIp: () => address,
    };
  } catch (error) {
    tcp.destroy();
    throw late ? new Error("timed out during opening handshake") : error;
  } finally {
    clearTimeout(deadline);
  }
}
