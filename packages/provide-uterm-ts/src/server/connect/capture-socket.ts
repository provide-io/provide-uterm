//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The socket that a captured terminal writes what it draws to. */

import type { Socket } from "node:net";
import { type CaptureFrame, CaptureQueue, CaptureShortRead, readCaptureFrames } from "../../pty/index.ts";
import type { Logger } from "../../telemetry/index.ts";
import { ByteReader } from "./byte-reader.ts";
import { UnixServer } from "./unix-server.ts";

/** Most producers at once: each child of a captured shell is one. */
const MAX_CONNECTIONS = 1024;

/** Exactly `size` bytes of `bytes`, or {@link CaptureShortRead}. */
async function readExactly(bytes: ByteReader, size: number): Promise<Uint8Array> {
  const parts: Uint8Array[] = [];
  let missing = size;
  while (missing > 0) {
    // A connection that broke has ended.
    const part = await bytes.take(missing).catch(() => new Uint8Array());
    if (part.length === 0) {
      throw new CaptureShortRead();
    }
    parts.push(part);
    missing -= part.length;
  }
  return Buffer.concat(parts);
}

/** Collects the frames of everybody who connects. */
export class CaptureSocket {
  readonly #path: string;
  readonly #mode: number;
  readonly #logger: Logger;
  readonly #frames = new CaptureQueue();
  #server: UnixServer | undefined;

  constructor(path: string, mode: number, logger: Logger) {
    this.#path = path;
    this.#mode = mode;
    this.#logger = logger;
  }

  /** @throws {Error} When the path cannot be listened at. */
  async start(): Promise<void> {
    this.#server = await UnixServer.listen(this.#path, {
      mode: this.#mode,
      maxConnections: MAX_CONNECTIONS,
      onConnection: (socket) => void this.#serve(socket),
    });
  }

  async #serve(socket: Socket): Promise<void> {
    const bytes = new ByteReader(socket);
    const ended = await readCaptureFrames({ readExactly: (size) => readExactly(bytes, size) }, (frame) => {
      const { dropped } = this.#frames;
      this.#frames.push(frame);
      // At each doubling, so that a flood of frames is not one of the log.
      if (Math.clz32(dropped) !== Math.clz32(this.#frames.dropped)) {
        this.#logger.warn({ dropped: this.#frames.dropped }, "capture_backpressure_drop_oldest");
      }
    });
    if (ended === "frame-too-large") {
      this.#logger.warn({ path: this.#path }, "capture_frame_too_large");
    }
    socket.destroy();
  }

  /** The next frame that has come, if there is one. */
  read(): CaptureFrame | undefined {
    return this.#frames.pop();
  }

  async stop(): Promise<void> {
    const server = this.#server;
    this.#server = undefined;
    await server?.close();
  }
}
