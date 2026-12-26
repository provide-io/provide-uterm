//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The last output of a program that has ended. */

import { readSync } from "node:fs";
import type { Readable } from "node:stream";
import type { IPty } from "node-pty";

/** What of a terminal is not in node-pty's types. On Windows it has no descriptor. */
interface Descriptor {
  fd?: number;
  _socket: Readable;
}

/** The most that is read at the end. Something that the program left behind may write for ever. */
const MOST_BYTES = 1 << 20;
const CHUNK_BYTES = 1 << 16;

/**
 * Have all that `terminal` still holds handed over before it is let go of.
 *
 * node-pty destroys it 200 ms after its program has ended. What this process
 * has not read by then, because it was busy or has it wait for a slow reader,
 * would be gone.
 */
export function keepLastOutput(terminal: IPty): void {
  const { fd, _socket: socket } = terminal as unknown as Descriptor;
  if (fd === undefined) {
    return;
  }
  const destroy = socket.destroy;
  socket.destroy = (error) => {
    if (!socket.destroyed) {
      handOver(socket, fd);
    }
    return destroy.call(socket, error);
  };
}

/** Hand over what `socket` has read, and then what is left at `fd`. Neither waits for more. */
function handOver(socket: Readable, fd: number): void {
  for (let left = MOST_BYTES; left > 0; ) {
    while (socket.read() !== null) {
      // Told like everything else that comes.
    }
    const chunk = Buffer.alloc(CHUNK_BYTES);
    let size: number;
    try {
      size = readSync(fd, chunk);
    } catch {
      // Nothing there, or its end.
      return;
    }
    if (size === 0) {
      return;
    }
    socket.push(chunk.subarray(0, size));
    left -= size;
  }
}
