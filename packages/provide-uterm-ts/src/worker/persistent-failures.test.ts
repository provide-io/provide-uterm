//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { EventEmitter } from "node:events";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { IPty } from "node-pty";
import { afterEach, assert, expect, it, vi } from "vitest";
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

it.skipIf(process.platform === "win32")(
  "responds once without a viewer and keeps queries off both live paths",
  async ({ onTestFinished }) => {
    const { options, child } = setup(onTestFinished);
    const output = vi.fn();
    const hub = vi.spyOn(hubs, "connectHub").mockReturnValue({ output, close: vi.fn() });
    const remoteOutput = vi.fn((text: string) => text.replaceAll("private", "public"));
    const worker = await startWorker({ ...options, server: "https://example.test", remoteOutput });
    try {
      child.emit("data", "private\x1b[2;3H\x1b[6");
      child.emit("data", "n\x1b[c\x1b]11;?\x07\x1b[?u");
      await expect
        .poll(() => child.write.mock.calls.map(([bytes]) => String(bytes)).join(""))
        .toBe("\x1b[2;3R\x1b[?1;0c\x1b[?0u");
      expect(output.mock.calls.flat().join("")).toBe("public\x1b[2;3H");
      const frame = hub.mock.calls[0]?.[3].getSnapshot();
      expect(frame?.screen).toContain("public");
      expect(frame?.ansi_repaint).not.toContain("private");
    } finally {
      child.emit("exit");
      await worker.done;
    }
  },
);

it.skipIf(process.platform === "win32")(
  "repairs late alternate-screen viewers from only the filtered main page",
  async ({ onTestFinished }) => {
    const { options, child } = setup(onTestFinished);
    const output = vi.fn();
    const hub = vi.spyOn(hubs, "connectHub").mockReturnValue({ output, close: vi.fn() });
    const remoteOutput = vi.fn((text: string) => text.replace("private", "public"));
    const worker = await startWorker({ ...options, server: "https://example.test", remoteOutput });
    try {
      child.emit("data", "private\x1b[?1049hEDITOR");
      expect(hub.mock.calls[0]?.[3].getSnapshot()?.ansi_repaint).not.toContain("public");
      output.mockClear();
      child.emit("data", "\x1b[?1049l!");
      expect(remoteOutput).toHaveBeenLastCalledWith("\x1b[?1049l!");
      const restored = output.mock.calls.flat().join("");
      expect(restored).toContain("public!");
      expect(restored).not.toContain("private");
      expect(worker.snapshot().screen).toContain("private!");
    } finally {
      child.emit("exit");
      await worker.done;
    }
  },
);

it.skipIf(process.platform === "win32")(
  "rejects bad colours before launching the worker",
  async ({ onTestFinished }) => {
    const { options, spawn } = setup(onTestFinished);
    for (const colour of ["", "#fff", "#123456\x1b", "112233", "#123456\n", "#gg0000"]) {
      await expect(startWorker({ ...options, foreground: colour })).rejects.toThrow(/colour/);
      await expect(startWorker({ ...options, background: colour })).rejects.toThrow(/colour/);
    }
    expect(spawn).not.toHaveBeenCalled();
  },
);

it.skipIf(process.platform === "win32")(
  "keeps styles on filtered repaints and answers colour requests once",
  async ({ onTestFinished }) => {
    const { options, child } = setup(onTestFinished);
    const output = vi.fn();
    const hub = vi.spyOn(hubs, "connectHub").mockReturnValue({ output, close: vi.fn() });
    const worker = await startWorker({
      ...options,
      server: "https://example.test",
      remoteOutput: (value) => value.replace("private", "public"),
      foreground: "#0203FE",
      background: "#00aaFF",
    });
    try {
      child.emit("data", "\x1b[2;8mprivate\x1b[0m\x1b]11;?\x07\x1b]10;?\x1b\\");
      await expect
        .poll(() => child.write.mock.calls.map(([bytes]) => String(bytes)).join(""))
        .toBe("\x1b]11;rgb:0000/aaaa/ffff\x1b\\\x1b]10;rgb:0202/0303/fefe\x1b\\");
      expect(output.mock.calls.flat().join("")).toBe("\x1b[2;8mpublic\x1b[0m");
      expect(hub.mock.calls[0]?.[3].getSnapshot()?.ansi_repaint).toContain("\x1b[0;2;8mpublic");
      expect(worker.snapshot().screen.trim()).toBe("private");
    } finally {
      child.emit("exit");
      await worker.done;
    }
  },
);

it.skipIf(process.platform === "win32")(
  "drains final output without replying to a closing PTY or forwarding a suppressed chunk",
  async ({ onTestFinished }) => {
    const { options, child } = setup(onTestFinished);
    const output = vi.fn();
    const hub = vi.spyOn(hubs, "connectHub").mockReturnValue({ output, close: vi.fn() });
    const worker = await startWorker({
      ...options,
      server: "https://example.test",
      remoteOutput: (text) => text.replace("private", ""),
    });
    child.emit("data", "private");
    const done = worker.shutdown();
    try {
      child.emit("data", "\x1b[?ulast");
      // An incomplete UTF-8 sequence is visible as a replacement character only at EOF.
      child.emit("data", Buffer.from([0xe2, 0x82]));
    } finally {
      child.emit("exit");
      await done;
    }
    expect(child.write).not.toHaveBeenCalled();
    expect(output.mock.calls).toEqual([["last"], ["\ufffd"]]);
    expect(worker.snapshot().screen.trim()).toBe("privatelast\ufffd");
    const remoteScreen = hub.mock.calls[0]?.[3].getSnapshot()?.screen;
    assert(typeof remoteScreen === "string");
    expect(remoteScreen.trim()).toBe("last\ufffd");
  },
);
