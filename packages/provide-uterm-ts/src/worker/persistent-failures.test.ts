//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { EventEmitter } from "node:events";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { IPty } from "node-pty";
import { afterEach, expect, it, vi } from "vitest";
import * as pty from "../pty/spawn.ts";
import * as hubs from "./hub.ts";
import { startWorker } from "./persistent.ts";

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function setup(finished: (f: () => void) => void) {
  const root = mkdtempSync(join(tmpdir(), "pf-"));
  finished(() => rmSync(root, { recursive: true, force: true }));
  const options = { id: "one", socketPath: join(root, "s"), argv: ["test"] };
  const child = Object.assign(new EventEmitter(), {
    kill: vi.fn(),
    write: vi.fn(),
    resize: vi.fn(),
    pid: 1,
    onData(this: EventEmitter, handler: () => void) {
      this.on("data", handler);
    },
    onExit(this: EventEmitter, handler: () => void) {
      this.on("exit", handler);
    },
  });
  const spawn = vi.spyOn(pty, "spawnInTerminal").mockResolvedValue(child as unknown as IPty);
  return { options, child, spawn };
}
it.skipIf(process.platform === "win32")("cleans up failed PTY and hub startups", async ({ onTestFinished }) => {
  const { options, child, spawn } = setup(onTestFinished);
  spawn.mockRejectedValueOnce(new Error("no terminal"));
  await expect(startWorker(options)).rejects.toThrow("no terminal");
  expect(existsSync(options.socketPath)).toBe(false);
  vi.spyOn(hubs, "connectHub").mockImplementation(() => {
    throw new Error("hub failed");
  });
  child.kill.mockImplementation(() => queueMicrotask(() => child.emit("exit")));
  await expect(startWorker({ ...options, server: "https://example.test" })).rejects.toThrow("hub failed");
  expect(child.kill).toHaveBeenCalledOnce();
  expect(existsSync(options.socketPath)).toBe(false);
});
it.skipIf(process.platform === "win32")(
  "reaps a process ignoring cancellation during startup",
  async ({ onTestFinished }) => {
    const { options, child, spawn } = setup(onTestFinished);
    const controller = new AbortController();
    spawn.mockImplementation(async () => {
      controller.abort();
      return child as unknown as IPty;
    });
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const worker = await startWorker({ ...options, signal: controller.signal });
    expect(child.kill).toHaveBeenCalledOnce();
    vi.advanceTimersByTime(1000);
    expect(child.kill).toHaveBeenLastCalledWith("SIGKILL");
    child.emit("exit");
    await worker.done;
    expect(existsSync(options.socketPath)).toBe(false);
  },
);
it.skipIf(process.platform === "win32")(
  "withholds failed and oversized filter output while preserving the host display",
  async ({ onTestFinished }) => {
    const { options, child } = setup(onTestFinished);
    const output = vi.fn();
    const hub = vi.spyOn(hubs, "connectHub").mockReturnValue({ output, close: vi.fn() });
    const remoteOutput = vi
      .fn((text: string) => text)
      .mockImplementationOnce(() => {
        throw new Error("blocked");
      })
      .mockReturnValueOnce("x".repeat((1 << 20) + 1));
    const worker = await startWorker({ ...options, server: "https://example.test", remoteOutput });
    child.emit("data", "one");
    child.emit("data", "two");
    child.emit("data", "three");
    expect(output.mock.calls).toEqual([["three"]]);
    expect(worker.snapshot().screen).toContain("onetwothree");
    expect(hub.mock.calls[0]?.[3].getSnapshot()?.screen).not.toContain("one");
    child.emit("exit");
    await worker.done;
  },
);
