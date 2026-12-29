//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Starting a program in a terminal of its own. */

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
 * Start a program with node-pty, and hand over all that it shows.
 *
 * node-pty is imported here rather than at module load: it is a native module,
 * and a machine without it should still be able to use everything else.
 *
 * @throws {Error} If a terminal cannot be allocated.
 */
export async function spawnInTerminal(...asked: Parameters<typeof import("node-pty").spawn>): Promise<IPty> {
  const { spawn } = await import("node-pty");
  const terminal = spawn(...asked);
  keepLastOutput(terminal);
  return terminal;
}

/**
 * Have all that `terminal` still holds handed over before it is let go of.
 *
 * node-pty destroys it 200 ms after its program has ended. What this process
 * has not read by then, because it was busy or has it wait for a slow reader,
 * would be gone.
 */
function keepLastOutput(terminal: IPty): void {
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
  let left = MOST_BYTES;
  for (;;) {
    while (socket.read() !== null) {
      // Told like everything else that comes.
    }
    // Deliver even the chunk that exhausted the budget before destroying the stream.
    if (left === 0) {
      return;
    }
    const chunk = Buffer.alloc(Math.min(CHUNK_BYTES, left));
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
