//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { Readable } from "node:stream";
import { expect, it, vi } from "vitest";
import { spawnInTerminal } from "./spawn.ts";

const { spawn, read } = vi.hoisted(() => ({ spawn: vi.fn(), read: vi.fn() }));
vi.mock("node-pty", () => ({ spawn }));
vi.mock("node:fs", () => ({ readSync: read }));

const limit = 1 << 20;
const chunk = 1 << 16;

it.each([chunk, 503])("hands over the full last MiB exactly once with a first read of %i", async (first) => {
  const socket = new Readable({ read() {} });
  const seen: Buffer[] = [];
  socket.on("data", (data) => seen.push(data));
  socket.pause();
  spawn.mockReturnValue({ fd: 12, _socket: socket });
  let bytes = 0;
  const source = Buffer.alloc(limit + chunk);
  for (let index = 0; index < source.length; index += 1) source[index] = index % 251;
  read.mockClear().mockImplementation((fd: number, buffer: Buffer) => {
    if (fd !== 12 || bytes === source.length) throw new Error("descriptor closed");
    const size = source.copy(buffer, 0, bytes, bytes + (bytes === 0 ? first : buffer.length));
    bytes += size;
    return size;
  });
  await spawnInTerminal("example", [], {});
  socket.destroy();
  socket.destroy();
  expect(bytes).toBe(limit);
  expect(read).toHaveBeenCalledTimes(1 + Math.ceil((limit - first) / chunk));
  const delivered = Buffer.concat(seen);
  expect(delivered.length).toBe(limit);
  expect(delivered.equals(source.subarray(0, limit))).toBe(true);
});

it("leaves destruction alone on platforms without a descriptor", async () => {
  const socket = new Readable({ read() {} });
  const destroy = socket.destroy;
  spawn.mockReturnValue({ _socket: socket });
  await spawnInTerminal("example", [], {});
  expect(socket.destroy).toBe(destroy);
  socket.destroy();
});

it.each(["eof", "error"])("hands over buffered bytes before %s and never reads a closed descriptor", async (end) => {
  const socket = new Readable({ read() {} });
  const seen: string[] = [];
  socket.on("data", (data) => seen.push(data.toString()));
  socket.pause();
  socket.push("last");
  spawn.mockReturnValue({ fd: 15, _socket: socket });
  read.mockClear().mockImplementation(() => {
    if (end === "error" || read.mock.calls.length > 1) throw new Error("ended");
    return 0;
  });
  await spawnInTerminal("example", [], {});
  socket.destroy();
  socket.destroy();
  expect(socket.destroyed).toBe(true);
  expect(seen).toEqual(["last"]);
  expect(read).toHaveBeenCalledTimes(1);
});
