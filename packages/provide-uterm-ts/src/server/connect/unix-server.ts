//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A Unix socket that only those its mode names can connect to. */

import { once } from "node:events";
import { chmodSync } from "node:fs";
import { lstat, rm } from "node:fs/promises";
import { connect, createServer, type Server, type Socket } from "node:net";
import { validateSocketPath } from "../../pty/index.ts";

/** What nobody has to be told. */
const ignored = () => undefined;

/**
 * Take a socket away that nothing listens on any more.
 *
 * One left by a server that died has to go before the bind, and one that
 * another session is served by must not. Only a refused connection tells them
 * apart, so everything else stays, and the bind fails on it.
 */
async function clearStaleSocket(path: string): Promise<void> {
  const there = await lstat(path).catch(ignored);
  if (there?.isSocket() !== true) {
    return;
  }
  const probe = connect({ path });
  const refusal = await once(probe, "connect").catch((error: NodeJS.ErrnoException) => error.code);
  probe.destroy();
  if (refusal === "ECONNREFUSED") {
    await rm(path, { force: true });
  }
}

/** One that is listening. */
export class UnixServer {
  readonly #server: Server;
  readonly #connections: Set<Socket>;

  private constructor(server: Server, connections: Set<Socket>) {
    this.#server = server;
    this.#connections = connections;
  }

  /**
   * Listen at `path`.
   *
   * @param mode Who may connect: 0600, or 0660 for the directory's group too.
   * @param maxConnections Past this many at once, the next is closed.
   * @throws {Error} When the path is not one, or something else is there.
   */
  static async listen(
    path: string,
    options: { mode: number; maxConnections: number; onConnection: (socket: Socket) => void },
  ): Promise<UnixServer> {
    validateSocketPath(path);
    await clearStaleSocket(path);
    const connections = new Set<Socket>();
    const server = createServer((socket) => {
      connections.add(socket);
      socket.on("close", () => connections.delete(socket));
      // Its reader is told by the end of the bytes.
      socket.on("error", ignored);
      options.onConnection(socket);
    });
    server.maxConnections = options.maxConnections;
    // Bound and listening within this call, so nobody gets in before the mode
    // is set. The umask leaves its owner all of a directory made meanwhile.
    const umask = process.umask(options.mode === 0o600 ? 0o077 : 0o007);
    try {
      server.listen({ path });
      if (server.listening) {
        chmodSync(path, options.mode);
      }
    } finally {
      process.umask(umask);
    }
    await once(server, "listening");
    // Out of descriptors, say: the next one may be let in.
    server.on("error", ignored);
    return new UnixServer(server, connections);
  }

  /** Close it and every connection, and take its file away. */
  async close(): Promise<void> {
    const closed = once(this.#server, "close");
    this.#server.close();
    for (const socket of this.#connections) {
      socket.destroy();
    }
    await closed;
  }
}
