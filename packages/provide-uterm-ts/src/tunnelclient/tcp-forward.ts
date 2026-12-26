//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A local TCP port on the TCP channel of a tunnel.
 *
 * Port of the relays in the Python module `provide.uterm.cli.tunnel`. The
 * channel carries one stream and names no connection, so there is one at a time;
 * others wait for their turn. What arrives while there is none is for one that
 * has gone, and is not given to the next.
 */

import type { Socket } from "node:net";
import { CHANNEL_TCP, encodeControl, encodeFrame, FLAG_EOF, isEof } from "../tunnel/index.ts";
import type { TunnelSocket } from "./client.ts";
import { frameOf } from "./node-socket.ts";

export interface ForwardLimits {
  /** How long the far end may be silent once the near one has said its last, in milliseconds. */
  lingerMs: number;
  /** How long the near end may take over what it is sent. */
  writeTimeoutMs: number;
}

export const DEFAULT_FORWARD_LIMITS: Readonly<ForwardLimits> = { lingerMs: 5000, writeTimeoutMs: 30_000 };

/** The connections of a local port, one after the other. */
export class TcpForward {
  readonly #tunnel: TunnelSocket;
  readonly #limits: ForwardLimits;
  readonly #waiting: Socket[] = [];
  #current: Socket | undefined;
  #ended = false;
  /** Ends the one that is on, when it has said its last and the far end says nothing. */
  #quiet: NodeJS.Timeout | undefined;

  constructor(tunnel: TunnelSocket, limits: ForwardLimits = DEFAULT_FORWARD_LIMITS) {
    this.#tunnel = tunnel;
    this.#limits = limits;
  }

  /** Take `socket`, once those before it are done. It is neither read nor closed by anybody else. */
  add(socket: Socket): void {
    // A connection that breaks is closed as well, which is what is looked at.
    socket.on("error", () => undefined);
    this.#waiting.push(socket);
    if (this.#ended) {
      socket.destroy();
    } else {
      this.#next();
    }
  }

  /**
   * Say what this is, and carry on until the tunnel ends.
   *
   * @param ready Called once the server knows.
   */
  async run(port: number, ready: () => void): Promise<void> {
    await this.#tunnel.send(
      encodeControl({ type: "open", channel: CHANNEL_TCP, tunnel_type: "tcp", local_port: port }),
    );
    ready();
    try {
      for (;;) {
        const frame = frameOf(await this.#tunnel.recv());
        const socket = this.#current;
        if (frame?.channel !== CHANNEL_TCP || socket === undefined) {
          continue;
        }
        this.#quiet?.refresh();
        if (isEof(frame)) {
          this.#finish(socket);
          this.#over(socket);
        } else {
          await this.#write(socket, frame.payload);
        }
      }
    } catch {
      // The tunnel has ended, and everything that was on it.
    } finally {
      this.#ended = true;
      for (const socket of [this.#current, ...this.#waiting.splice(0)]) {
        socket?.destroy();
      }
    }
  }

  /** Give `data` to `socket`, and wait until there is room for more. */
  async #write(socket: Socket, data: Uint8Array): Promise<void> {
    if (socket.destroyed || socket.write(data)) {
      return;
    }
    const late = setTimeout(() => socket.destroy(), this.#limits.writeTimeoutMs);
    await new Promise<void>((resolve) => {
      const done = () => {
        socket.off("drain", done).off("close", done);
        resolve();
      };
      socket.on("drain", done).on("close", done);
    });
    clearTimeout(late);
  }

  /** Close `socket` once it has what it was sent. */
  #finish(socket: Socket): void {
    const late = setTimeout(() => socket.destroy(), this.#limits.writeTimeoutMs);
    socket.once("close", () => clearTimeout(late));
    socket.destroySoon();
  }

  #next(): void {
    if (this.#current !== undefined) {
      return;
    }
    const socket = this.#waiting.shift();
    this.#current = socket;
    if (socket !== undefined) {
      void this.#carry(socket);
    }
  }

  /** `socket` has had its turn. */
  #over(socket: Socket): void {
    if (this.#current === socket) {
      clearTimeout(this.#quiet);
      this.#quiet = undefined;
      this.#current = undefined;
      this.#next();
    }
  }

  /** Send what `socket` says, and then hear out the far end. */
  async #carry(socket: Socket): Promise<void> {
    const gone = new Promise<void>((resolve) => {
      socket.once("close", () => resolve());
    });
    try {
      for await (const data of socket.iterator({ destroyOnReturn: false })) {
        if (this.#current !== socket) {
          return;
        }
        await this.#tunnel.send(encodeFrame(CHANNEL_TCP, data as Buffer));
      }
    } catch {
      // It broke, or the tunnel did.
    }
    // One that the far end has ended says no more on the channel: that is the next one's.
    if (this.#current === socket) {
      await this.#tunnel.send(encodeFrame(CHANNEL_TCP, new Uint8Array(), FLAG_EOF)).catch(() => undefined);
      if (!socket.destroyed) {
        this.#quiet = setTimeout(() => socket.destroy(), this.#limits.lingerMs);
        await gone;
      }
    }
    this.#over(socket);
  }
}
