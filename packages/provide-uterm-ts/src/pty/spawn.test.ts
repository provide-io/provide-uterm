//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Starting programs with node-pty, and what a terminal still holds when it lets go of it. */

import { readdirSync } from "node:fs";
import type { Readable } from "node:stream";
import type { IPty } from "node-pty";
import { expect, it, onTestFinished, vi } from "vitest";
import { spawnInTerminal } from "./index.ts";

vi.setConfig({ testTimeout: 30_000 });

/** A terminal that is not read, with a program that runs `script`, and what it has handed over. */
async function unread(script: string) {
  const terminal = (await spawnInTerminal("/bin/sh", ["-c", script], {})) as IPty & { _socket: Readable };
  onTestFinished(() => terminal.kill("SIGKILL"));
  const seen: string[] = [];
  terminal.onData((text) => seen.push(text));
  terminal.pause();
  return { terminal, socket: terminal._socket, seen };
}

/** Long enough for a program to have shown something, and to have been held up. */
const later = () => new Promise((resolve) => setTimeout(resolve, 500));

it("is handed over in its order, and only once", async () => {
  const { terminal, socket, seen } = await unread(
    "stty raw -echo; echo first; read x; head -c 500 /dev/zero; echo é; sleep 60",
  );
  terminal.resume();
  await expect.poll(() => seen.join(""), { timeout: 10_000 }).toBe("first\n");
  terminal.pause();
  terminal.write("\n");
  await later();
  expect(seen.join("")).toBe("first\n");
  socket.destroy();
  expect(seen.join("")).toBe(`first\n${"\0".repeat(500)}é\n`);
  socket.destroy();
  await later();
  expect(seen.join("")).toHaveLength(508);
});

it("has an end, though something goes on writing", async () => {
  const { socket, seen } = await unread("exec cat /dev/zero");
  await later();
  const began = performance.now();
  socket.destroy();
  expect(performance.now() - began).toBeLessThan(10_000);
  expect(socket.destroyed).toBe(true);
  expect(seen.join("").length).toBeGreaterThan(0);
});

/** How many files and terminals this process has open. */
const open = () => readdirSync(process.platform === "linux" ? "/proc/self/fd" : "/dev/fd").length;

it("leaves nothing open of a program that has ended", async () => {
  const run = async () => {
    const terminal = await spawnInTerminal("/bin/echo", ["shown"], {});
    let shown = "";
    terminal.onData((text) => {
      shown += text;
    });
    await new Promise((resolve) => terminal.onExit(resolve));
    return shown;
  };
  // The first loads what the others share.
  await run();
  const before = open();
  const ran: string[] = [];
  for (let count = 0; count < 30; count += 1) {
    ran.push(await run());
  }
  expect(ran).toEqual(Array(30).fill("shown\r\n"));
  await expect.poll(open, { timeout: 5000 }).toBeLessThanOrEqual(before);
});
