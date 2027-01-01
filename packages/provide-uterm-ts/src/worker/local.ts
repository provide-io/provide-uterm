//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** One private local viewer. Raw output is independent of the network link. */
import { once } from "node:events";
import { chmodSync, lstatSync } from "node:fs";
import { createConnection, createServer, type Socket } from "node:net";
import { dirname, isAbsolute } from "node:path";
import { QUEUE_CAP } from "../pty/node-backend.ts";

export function validateSocketPath(path: string): void {
  if (process.getuid === undefined) throw new Error("local workers require Unix");
  if (
    typeof path !== "string" ||
    !isAbsolute(path) ||
    path.includes("\0") ||
    path.endsWith("/") ||
    Buffer.byteLength(path) > 100
  ) {
    throw new RangeError("worker socket must be an absolute path of at most 100 UTF-8 bytes");
  }
}

function requirePrivateParent(path: string): void {
  validateSocketPath(path);
  const parent = lstatSync(dirname(path));
  if (!parent.isDirectory() || parent.uid !== process.getuid?.() || (parent.mode & 0o077) !== 0) {
    throw new Error("worker socket needs a private directory owned by the current user");
  }
}

/** A raw duplex stream. End it to detach. A second client gets immediate EOF. */
export async function attachWorker(path: string): Promise<Socket> {
  requirePrivateParent(path);
  const file = lstatSync(path);
  if (!file.isSocket() || file.uid !== process.getuid?.() || (file.mode & 0o777) !== 0o600) {
    throw new Error("expected a 0600 worker socket owned by the current user");
  }
  const socket = createConnection(path);
  await once(socket, "connect");
  return socket;
}

/** Bind before spawning, so a collision never starts somebody else's program. */
export async function listenLocal(path: string, repaint: () => string) {
  requirePrivateParent(path);
  if (lstatSync(path, { throwIfNoEntry: false })) throw new Error("worker socket path already exists");
  let active: Socket | undefined;
  let input: ((data: Buffer) => void) | undefined;
  const server = createServer({ pauseOnConnect: true }, (socket) => {
    socket.on("error", () => socket.destroy());
    if (active && !active.destroyed) {
      socket.destroy();
      return;
    }
    active = socket;
    socket.on("close", () => {
      if (active === socket) active = undefined;
    });
    socket.on("data", (bytes: Buffer) => input?.(bytes));
    write(Buffer.from(`\x1b[2J\x1b[H${repaint().replaceAll("\n", "\r\n")}`));
    if (input) socket.resume();
  });
  server.maxConnections = 2;
  server.listen(path);
  await once(server, "listening");
  try {
    chmodSync(path, 0o600);
  } catch (error) {
    server.close();
    throw error;
  }
  function write(bytes: Buffer): void {
    if (!active?.writable) return;
    if (active.writableLength + bytes.byteLength > QUEUE_CAP) {
      active.destroy();
      return;
    }
    active.write(bytes);
  }
  return {
    start(send: (data: Buffer) => void) {
      input = send;
      active?.resume();
    },
    write,
    close(): Promise<void> {
      input = undefined;
      return new Promise((resolve) => {
        // Allow the final write to drain, but a stalled reader cannot keep us alive.
        const timer = setTimeout(() => active?.destroy(), 1000);
        active?.end();
        server.close(() => {
          clearTimeout(timer);
          resolve();
        });
      });
    },
  };
}
