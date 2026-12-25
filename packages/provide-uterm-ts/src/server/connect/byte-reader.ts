//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Reading a stream in pieces, by whoever asks, when they ask. */

import type { Duplex } from "node:stream";

/** Everything that can end a wait for bytes. */
const CHANGES = ["readable", "end", "close"] as const;

/**
 * The bytes of a stream, taken as they are asked for.
 *
 * What nobody takes stays with the stream, which stops asking the far end for
 * more: a session nobody reads costs a fixed amount of memory.
 */
export class ByteReader {
  readonly #stream: Duplex;
  #failure: Error | undefined;

  constructor(stream: Duplex) {
    this.#stream = stream;
    stream.on("error", (error: Error) => {
      this.#failure ??= error;
    });
  }

  /**
   * Up to `max` bytes, once there are any. None at all means there never will be.
   *
   * @throws {Error} What broke the stream, once what came before has been taken.
   */
  async take(max: number): Promise<Uint8Array> {
    const stream = this.#stream;
    for (;;) {
      if (stream.readableLength > 0) {
        return stream.read(Math.min(max, stream.readableLength)) as Buffer;
      }
      if (this.#failure !== undefined) {
        throw this.#failure;
      }
      if (stream.readableEnded || stream.destroyed) {
        return new Uint8Array();
      }
      const changed = this.#change();
      // Asks for more without taking any, and notices an end nobody has read up to.
      stream.read(0);
      await changed;
    }
  }

  /** The next time there may be something to say. */
  #change(): Promise<void> {
    return new Promise((resolve) => {
      const done = () => {
        for (const change of CHANGES) {
          this.#stream.off(change, done);
        }
        resolve();
      };
      for (const change of CHANGES) {
        this.#stream.on(change, done);
      }
    });
  }
}

/** Write `data`, and wait until the far end has room for more. */
export function writeAll(stream: Duplex, data: Uint8Array): Promise<void> {
  return new Promise((resolve, reject) => {
    stream.write(data, (error) => (error ? reject(error) : resolve()));
  });
}

/** What `work` comes to, or `undefined` once `timeoutMs` has passed without. */
export async function within<T>(work: Promise<T>, timeoutMs: number): Promise<T | undefined> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<undefined>((resolve) => {
    timer = setTimeout(() => resolve(undefined), timeoutMs);
  });
  try {
    return await Promise.race([work, timeout]);
  } finally {
    clearTimeout(timer);
  }
}
