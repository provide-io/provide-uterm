//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The far ends of a captured terminal: what writes its output, and what takes its keystrokes. */

import { once } from "node:events";
import { mkdtempSync } from "node:fs";
import { rm } from "node:fs/promises";
import { connect, createServer, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { onTestFinished } from "vitest";
import { writeAll } from "../server/connect/byte-reader.ts";

/** A folder for sockets, whose paths have to be short. */
export function socketFolder(): string {
  const folder = mkdtempSync(join(tmpdir(), "u-"));
  onTestFinished(() => rm(folder, { recursive: true, force: true }));
  return folder;
}

/** One frame of a producer. */
export function captureFrame(channel: number, payload: string | Uint8Array): Buffer {
  const data = Buffer.from(payload);
  const header = Buffer.alloc(5);
  header.writeUInt8(channel);
  header.writeUInt32BE(data.length, 1);
  return Buffer.concat([header, data]);
}

/** Write to a capture socket, and hang up. */
export async function produce(path: string, ...frames: Uint8Array[]): Promise<void> {
  const socket = connect({ path });
  await once(socket, "connect");
  await writeAll(socket, Buffer.concat(frames));
  socket.end();
  socket.resume();
  await once(socket, "close");
}

/** Something that listens at `path` and keeps what it is told. */
export async function listener(
  path: string,
): Promise<{ heard: () => string; sockets: Socket[]; stop: () => Promise<void> }> {
  const sockets: Socket[] = [];
  let heard = "";
  const server = createServer((socket) => {
    sockets.push(socket);
    socket.on("error", () => undefined);
    socket.on("data", (data) => {
      heard += data.toString();
    });
  });
  const stop = async () => {
    for (const socket of sockets) {
      socket.destroy();
    }
    if (server.listening) {
      server.close();
      await once(server, "close");
    }
  };
  onTestFinished(stop);
  server.listen({ path });
  await once(server, "listening");
  return { heard: () => heard, sockets, stop };
}
