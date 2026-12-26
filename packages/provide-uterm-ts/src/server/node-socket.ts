//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * WebSockets on Node: a {@link SocketConnection} made of a socket of `ws`.
 *
 * Beside `node-http.ts` the only file in `src/server/` that touches a runtime.
 */

import { type IncomingMessage, STATUS_CODES } from "node:http";
import type { Duplex } from "node:stream";
import { WebSocket, WebSocketServer } from "ws";
import { wsFrameToChannelStr } from "../control-channel/index.ts";
import type { Logger } from "../telemetry/index.ts";
import { closeReason, MAX_WS_MESSAGE_BYTES, type SocketConnection, type SocketHandler } from "./ws/connection.ts";

/** Bytes received and not yet asked for, from which on nothing more is read. */
const MAX_UNREAD_BYTES = MAX_WS_MESSAGE_BYTES;

/** Bytes a peer may leave unread before its connection is given up. */
export const MAX_UNSENT_BYTES = 16 * 1024 * 1024;

/** How often a peer is asked whether it is still there, and how long it has to answer. */
export const PING_INTERVAL_MS = 20_000;

/** How long a peer has to answer a close, in milliseconds. A server that ends waits no longer for any. */
export const CLOSE_TIMEOUT_MS = 5000;

/** What a peer is told when the server stops: to come back to the next one. */
const SERVICE_RESTART = 1012;

/** What a conversation is given of a message: a string for text, bytes for a binary one. */
export type ReadMessage = (message: string | Uint8Array) => string;

/** One open socket. */
export class NodeSocket implements SocketConnection {
  readonly #ws: WebSocket;
  readonly #read: ReadMessage;
  readonly #unread: (string | Uint8Array)[] = [];
  readonly #ping: NodeJS.Timeout;
  #unreadBytes = 0;
  #over = false;
  #answered = true;
  #wake: (() => void) | undefined;

  constructor(ws: WebSocket, pingIntervalMs = PING_INTERVAL_MS, read: ReadMessage = wsFrameToChannelStr) {
    this.#ws = ws;
    this.#read = read;
    ws.on("message", (data: Buffer, isBinary) => {
      if (this.#over) {
        // Kept, it would stop the reading again, and the peer's goodbye is behind it.
        return;
      }
      this.#unread.push(isBinary ? data : data.toString("utf-8"));
      this.#unreadBytes += data.length;
      if (this.#unreadBytes > MAX_UNREAD_BYTES) {
        ws.pause();
      }
      this.#wake?.();
    });
    ws.on("pong", () => {
      this.#answered = true;
    });
    // Followed by a close, which is where the end is handled: without a
    // listener it would end the process.
    ws.on("error", () => undefined);
    ws.on("close", () => {
      clearInterval(this.#ping);
      this.#over = true;
      this.#wake?.();
    });
    this.#ping = setInterval(() => this.#lookAfterPeer(), pingIntervalMs);
    this.#ping.unref();
  }

  async receive(idleS: number): Promise<string | undefined> {
    const message = await this.receiveMessage(idleS);
    return message === undefined ? undefined : this.#read(message);
  }

  async receiveMessage(idleS: number): Promise<string | Uint8Array | undefined> {
    if (this.#unread.length === 0 && !this.#over) {
      await this.#somethingToRead(idleS);
    }
    const message = this.#unread.shift();
    if (this.#unread.length === 0) {
      this.#unreadBytes = 0;
      if (this.#ws.isPaused) {
        // Its answer to a ping is behind what was not read.
        this.#answered = true;
        this.#ws.resume();
      }
    }
    return message;
  }

  async sendText(payload: string): Promise<void> {
    if (this.#ws.readyState !== WebSocket.OPEN) {
      throw new Error("connection closed");
    }
    if (this.#ws.bufferedAmount > MAX_UNSENT_BYTES) {
      this.#ws.terminate();
      throw new Error("connection given up: its peer has stopped reading");
    }
    // A write that fails ends the connection, and that is noticed there.
    this.#ws.send(payload, () => undefined);
  }

  deliver(payload: string): Promise<void> {
    return this.#send(payload);
  }

  sendBytes(payload: Uint8Array): Promise<void> {
    return this.#send(payload);
  }

  /** Write one message, and wait until the platform has taken it. */
  #send(payload: string | Uint8Array): Promise<void> {
    return new Promise((resolve, reject) => {
      if (this.#ws.readyState !== WebSocket.OPEN) {
        reject(new Error("connection closed"));
        return;
      }
      this.#ws.send(payload, (error) => (error ? reject(error) : resolve()));
    });
  }

  close(code: number, reason = ""): void {
    // Nothing the peer says from now on is of interest.
    this.#over = true;
    this.#unread.length = 0;
    // A paused socket would never read the peer's answer.
    this.#ws.resume();
    this.#ws.close(code, closeReason(reason));
    setTimeout(() => this.#ws.terminate(), CLOSE_TIMEOUT_MS).unref();
    this.#wake?.();
  }

  #somethingToRead(idleS: number): Promise<void> {
    return new Promise((resolve) => {
      const timer = setTimeout(() => this.#wake?.(), idleS * 1000);
      this.#wake = () => {
        clearTimeout(timer);
        this.#wake = undefined;
        resolve();
      };
    });
  }

  #lookAfterPeer(): void {
    if (this.#ws.isPaused) {
      return;
    }
    if (!this.#answered) {
      this.#ws.terminate();
      return;
    }
    this.#answered = false;
    this.#ws.ping(() => undefined);
  }
}

/** The sockets of one server. */
export class NodeSockets {
  readonly #server = new WebSocketServer({
    noServer: true,
    clientTracking: false,
    maxPayload: MAX_WS_MESSAGE_BYTES,
  });
  /** The conversations that are held: what ends their waits, and when they are over. */
  readonly #open = new Map<NodeSocket, { gone: AbortController; over: Promise<unknown> }>();
  readonly #logger: Logger;
  readonly #read: ReadMessage | undefined;
  #stopping = false;

  constructor(logger: Logger, read?: ReadMessage) {
    this.#logger = logger;
    this.#read = read;
  }

  /** Complete an upgrade that was allowed, and have the conversation. */
  accept(message: IncomingMessage, raw: Duplex, head: Buffer, handler: SocketHandler): void {
    this.#server.handleUpgrade(message, raw, head, (ws) => {
      const connection = new NodeSocket(ws, PING_INTERVAL_MS, this.#read);
      if (this.#stopping) {
        connection.close(SERVICE_RESTART, "server shutting down");
        return;
      }
      const gone = new AbortController();
      const closed = new Promise<void>((resolve) => {
        ws.once("close", () => {
          gone.abort();
          resolve();
        });
      });
      const held = handler(connection, gone.signal).then(
        () => connection.close(1000),
        (error: unknown) => {
          this.#logger.error({ error }, "ws_handler_failed");
          connection.close(1011, "internal error");
        },
      );
      const over = Promise.all([held, closed]).then(() => {
        this.#open.delete(connection);
      });
      this.#open.set(connection, { gone, over });
    });
  }

  /** End every conversation, and wait until each has been cleaned up after. */
  async close(): Promise<void> {
    this.#stopping = true;
    const open = [...this.#open];
    for (const [connection, { gone }] of open) {
      connection.close(SERVICE_RESTART, "server shutting down");
      gone.abort();
    }
    await Promise.all(open.map(([, { over }]) => over));
  }
}

/** Answer an upgrade with a refusal, and end the connection. */
export async function refuseUpgrade(response: Response, raw: Duplex): Promise<void> {
  const body = Buffer.from(await response.arrayBuffer());
  const headers = [...response.headers].map(([name, value]) => `${name}: ${value}\r\n`).join("");
  raw.write(
    `HTTP/1.1 ${response.status} ${STATUS_CODES[response.status]}\r\n${headers}content-length: ${body.length}\r\nconnection: close\r\n\r\n`,
  );
  raw.end(body);
}
