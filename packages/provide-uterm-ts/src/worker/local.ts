//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** One private local viewer. Raw output is independent of the network link. */
import { once } from "node:events";
import { chmodSync, linkSync, lstatSync } from "node:fs";
import { createConnection, createServer, type Socket } from "node:net";
import { dirname, isAbsolute } from "node:path";
import { LocalOverlay } from "../overlay/local.ts";
import { QUEUE_CAP } from "../pty/node-backend.ts";
import { ownerPath, recover, removeSame } from "./ownership.ts";
import { encodeLocalInput, endFrame, LocalInput, promptFrame } from "./wire.ts";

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

/** Read using LocalOutput, write encodeLocalInput or encodeLocalResize and end to detach. */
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
  await recover(path);
  // libuv unlinks its bound address on close. Publish a hard link instead
  // so a replacement at the public path cannot be deleted by server.close().
  const alias = `${path}.u`;
  const owner = ownerPath(path);
  if (lstatSync(path, { throwIfNoEntry: false }) || lstatSync(alias, { throwIfNoEntry: false }))
    throw new Error("worker socket path already exists");
  let active: Socket | undefined;
  let seq = 0;
  type Prompt = { id: number; overlay: LocalOverlay; resolve: (key: string | null) => void; timer: NodeJS.Timeout };
  let pending: Prompt | undefined;
  const listeners = new Set<(attached: boolean) => void>();
  function notify(attached: boolean) {
    for (const listener of [...listeners]) {
      try {
        listener(attached);
      } catch {
        /* Observers cannot own a connection. */
      }
    }
  }
  function repaintNow() {
    write(encodeLocalInput(Buffer.from(repaint())));
  }
  function finish(key: string | null, redraw: boolean) {
    const request = pending;
    if (!request) return;
    pending = undefined;
    clearTimeout(request.timer);
    request.overlay.cancel();
    if (redraw) {
      write(endFrame(request.id));
      repaintNow();
    }
    request.resolve(key);
  }
  function drop(socket: Socket) {
    if (active !== socket) return;
    active = undefined;
    finish(null, false);
    notify(false);
  }
  let input: { send: (bytes: Buffer) => void; resize: (cols: number, rows: number) => void } | undefined;
  const server = createServer({ pauseOnConnect: true }, (socket) => {
    socket.on("error", () => socket.destroy());
    if (active && !active.destroyed) {
      socket.destroy();
      return;
    }
    if (active) drop(active);
    active = socket;
    socket.on("close", () => {
      drop(socket);
    });
    let consumed = false;
    const decoder = new LocalInput(
      (bytes) => {
        if (!pending && !consumed) input?.send(bytes);
      },
      (cols, rows) => input?.resize(cols, rows),
      (id, reply) => {
        consumed = true;
        if (!pending || pending.id !== id) return;
        const result = pending.overlay.feed(reply);
        const valid = result.kind === "key" && Buffer.from(result.key).equals(reply);
        finish(valid ? result.key : null, true);
      },
    );
    socket.on("data", (bytes: Buffer) => {
      try {
        if (active !== socket) return;
        consumed = false;
        decoder.feed(bytes);
      } catch {
        socket.destroy();
      }
    });
    repaintNow();
    notify(true);
    if (input) socket.resume();
  });
  server.maxConnections = 2;
  server.listen(alias);
  await once(server, "listening");
  const original = lstatSync(alias, { bigint: true });
  try {
    chmodSync(alias, 0o600);
    linkSync(alias, owner);
    linkSync(alias, path);
  } catch (error) {
    removeSame(owner, original);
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
    get attached() {
      return active?.writable === true;
    },
    start(send: (data: Buffer) => void, resize: (cols: number, rows: number) => void) {
      input = { send, resize };
      active?.resume();
    },
    write(bytes: Buffer) {
      if (!pending && active?.writable) write(encodeLocalInput(bytes));
    },
    onAttachmentChange(listener: (attached: boolean) => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    async prompt(text: string, cols: number, timeoutMs: number): Promise<string | null> {
      if (!Number.isInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 2147483647)
        throw new RangeError("invalid prompt timeout");
      const overlay = new LocalOverlay(text, cols);
      if (!active?.writable || pending) return null;
      seq = (seq + 1) >>> 0;
      const id = seq;
      return new Promise((resolve) => {
        pending = { id, overlay, resolve, timer: setTimeout(() => finish(null, true), timeoutMs) };
        write(promptFrame(id, cols, text));
      });
    },
    close(): Promise<void> {
      finish(null, true);
      input = undefined;
      removeSame(path, original);
      removeSame(owner, original);
      return new Promise((resolve) => {
        // Allow the final write to drain, but a stalled reader cannot keep us alive.
        const timer = setTimeout(() => active?.destroy(), 1000);
        active?.end();
        server.close(() => {
          clearTimeout(timer);
          if (active) drop(active);
          listeners.clear();
          resolve();
        });
      });
    },
  };
}
