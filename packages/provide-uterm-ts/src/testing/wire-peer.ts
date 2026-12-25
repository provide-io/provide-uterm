//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** One end of a terminal WebSocket, over the network, as a client holds it. */

import { once } from "node:events";
import { WebSocket } from "ws";
import {
  type ControlFrameChunk,
  ControlFrameDecoder,
  encodeControlFrame,
  wsFrameToChannelStr,
} from "../control-channel/index.ts";

type Frame = Record<string, unknown>;

/** How long nothing may come before nothing is taken to come. */
const QUIET_MS = 100;

/** How long something that has to come may take. */
const PATIENCE_MS = 5000;

/** A connection, and what came over it that nobody has asked about yet. */
export class WirePeer {
  readonly socket: WebSocket;
  /** How it ended. */
  readonly ended: Promise<{ code: number; reason: string }>;
  #frames: Frame[] = [];
  #wake: () => void = () => undefined;

  private constructor(socket: WebSocket) {
    this.socket = socket;
    const decoder = new ControlFrameDecoder();
    socket.on("message", (data: Buffer, isBinary) => {
      this.#frames.push(...decoder.feed(wsFrameToChannelStr(isBinary ? data : String(data))).map(asFrame));
      this.#wake();
    });
    socket.on("error", () => undefined);
    this.ended = new Promise((resolve) => {
      socket.once("close", (code, reason) => {
        this.#wake();
        resolve({ code, reason: reason.toString() });
      });
    });
  }

  /** Connect to `path` of the server at `baseUrl` with `token`. */
  static async dial(baseUrl: string, path: string, token: string): Promise<WirePeer> {
    const socket = new WebSocket(new URL(path, baseUrl.replace(/^http/, "ws")), {
      headers: { Authorization: `Bearer ${token}` },
    });
    const peer = new WirePeer(socket);
    await once(socket, "open");
    return peer;
  }

  send(frame: Frame): void {
    this.socket.send(encodeControlFrame(frame));
  }

  /** The next frame `wanted` picks. Those before it are let go. */
  async find(wanted: (frame: Frame) => boolean): Promise<Frame> {
    const deadline = Date.now() + PATIENCE_MS;
    for (;;) {
      const at = this.#frames.findIndex(wanted);
      if (at !== -1) {
        return this.#frames.splice(0, at + 1)[at] as Frame;
      }
      if (Date.now() > deadline || this.socket.readyState === WebSocket.CLOSED) {
        throw new Error(`did not come: ${JSON.stringify(this.#frames)}`);
      }
      await this.#something();
    }
  }

  /** The next frame of `type`. */
  type(type: string): Promise<Frame> {
    return this.find((frame) => frame.type === type);
  }

  /** The next order to a worker for `action`. */
  action(action: string): Promise<Frame> {
    return this.find((frame) => frame.action === action);
  }

  /** Everything a browser is told up to now, whatever the server is doing for it. */
  async heard(): Promise<Frame[]> {
    this.send({ type: "ping" });
    const deadline = Date.now() + PATIENCE_MS;
    while (!this.#frames.some(({ type }) => type === "pong") && Date.now() < deadline) {
      await this.#something();
    }
    return this.#frames.splice(0);
  }

  /** Everything that comes before nothing does. */
  async listen(): Promise<Frame[]> {
    await new Promise((resolve) => setTimeout(resolve, QUIET_MS));
    return this.#frames.splice(0);
  }

  async close(): Promise<void> {
    this.socket.close();
    await this.ended;
  }

  #something(): Promise<void> {
    return new Promise((resolve) => {
      const timer = setTimeout(resolve, QUIET_MS);
      this.#wake = () => {
        clearTimeout(timer);
        resolve();
      };
    });
  }
}

function asFrame(chunk: ControlFrameChunk): Frame {
  return chunk.kind === "data" ? { type: "data", data: chunk.data } : chunk.control;
}
