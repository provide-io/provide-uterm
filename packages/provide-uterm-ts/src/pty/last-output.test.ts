//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a terminal still holds when node-pty lets go of it. */

import type { Readable } from "node:stream";
import type { IPty } from "node-pty";
import { expect, it, onTestFinished, vi } from "vitest";
import { nodePty } from "./index.ts";
import { keepLastOutput } from "./last-output.ts";

vi.setConfig({ testTimeout: 30_000 });

/** A terminal that is not read, with a program that runs `script`, and what it has handed over. */
async function unread(script: string) {
  const terminal = (await nodePty()).spawn("/bin/sh", ["-c", script], {}) as IPty & { _socket: Readable };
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
    "stty raw; echo first; read x; head -c 500 /dev/zero; echo é; sleep 60",
  );
  keepLastOutput(terminal);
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
  const { terminal, socket, seen } = await unread("exec cat /dev/zero");
  keepLastOutput(terminal);
  await later();
  const began = performance.now();
  socket.destroy();
  expect(performance.now() - began).toBeLessThan(10_000);
  expect(socket.destroyed).toBe(true);
  expect(seen.join("").length).toBeGreaterThan(0);
});

it("is not looked for where a terminal has no descriptor", () => {
  const destroy = () => undefined;
  const terminal = { _socket: { destroy } };
  keepLastOutput(terminal as unknown as IPty);
  expect(terminal._socket.destroy).toBe(destroy);
});
