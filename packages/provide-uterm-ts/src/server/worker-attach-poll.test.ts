//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, expect, it, vi } from "vitest";
import { ShellSessionConnector, type WorkerMessage } from "../connectors/index.ts";
import { SessionHub } from "./session-hub.ts";
import { attachConnector } from "./worker-attach.ts";
import { workerLeft } from "./worker-presence.ts";

afterEach(() => {
  vi.useRealTimers();
});

it.each(["failed start", "detach"])("releases its lease watcher on %s", async (end) => {
  vi.useFakeTimers();
  const hub = new SessionHub();
  const cleanup = vi.spyOn(hub.lease, "cleanupExpired");
  const connector = new ShellSessionConnector("w1", "shell");
  if (end === "failed start") {
    vi.spyOn(connector, "getSnapshot").mockRejectedValueOnce(new Error("no screen"));
    await expect(attachConnector(hub, "w1", connector, "open")).rejects.toThrow("no screen");
  } else {
    const worker = await attachConnector(hub, "w1", connector, "open");
    await vi.advanceTimersByTimeAsync(1000);
    expect(cleanup).toHaveBeenCalledWith("w1");
    await worker.detach();
    cleanup.mockClear();
  }
  await vi.advanceTimersByTimeAsync(2000);
  expect(cleanup).not.toHaveBeenCalled();
});

it.each(["poll", "first output", "screen"])("stops saving on detach during %s", async (where) => {
  const hub = new SessionHub();
  const connector = new ShellSessionConnector("w1", "shell");
  await connector.start();
  const keeper = { noteOutput: vi.fn(), saveIfDue: vi.fn() };
  let resume!: (messages: WorkerMessage[]) => void;
  const wait = new Promise<WorkerMessage[]>((resolve) => {
    resume = resolve;
  });
  vi.spyOn(connector, "pollMessages").mockReturnValueOnce(wait);
  const take = vi.spyOn(connector, "getSnapshot");
  const worker = await attachConnector(hub, "w1", connector, "open", { keeper });
  if (where === "poll") await worker.detach();
  if (where === "first output") keeper.noteOutput.mockImplementationOnce(() => void worker.detach());
  if (where === "screen") {
    take.mockImplementationOnce(async () => {
      await worker.detach();
      return { type: "snapshot", screen: "too late", ts: 2 };
    });
  }
  resume([{ type: "term", data: "hello" }]);
  await new Promise((resolve) => setImmediate(resolve));
  expect(take).toHaveBeenCalledTimes(where === "screen" ? 2 : 1);
  expect(keeper.saveIfDue).not.toHaveBeenCalled();
});

it("notices a quiet worker removed from the hub before another poll", async () => {
  const hub = new SessionHub();
  const connector = new ShellSessionConnector("w1", "shell");
  await connector.start();
  const onRecovered = vi.fn();
  let resume!: () => void;
  const sleep = () =>
    new Promise<void>((resolve) => {
      resume = resolve;
    });
  const worker = await attachConnector(hub, "w1", connector, "open", { onRecovered, sleep });
  await new Promise((resolve) => setImmediate(resolve));
  const socket = hub.registry.get("w1")?.workerWs;
  if (!socket) throw new Error("no worker");
  await workerLeft(hub, "w1", socket);
  resume();
  const result = await Promise.race([worker.dropped, new Promise((resolve) => setImmediate(() => resolve("waiting")))]);
  await worker.detach();
  expect(result).toBe("closed");
  expect(onRecovered).not.toHaveBeenCalled();
});

it("drops the rest of a batch when the worker leaves during delivery", async () => {
  const hub = new SessionHub();
  const connector = new ShellSessionConnector("w1", "shell");
  const keeper = { noteOutput: vi.fn(), saveIfDue: vi.fn() };
  const worker = await attachConnector(hub, "w1", connector, "open", { keeper });
  const batch = worker.deliver([
    { type: "term", data: "first" },
    { type: "term", data: "later" },
  ]);
  await worker.detach();
  await batch;
  expect(keeper.noteOutput).toHaveBeenCalledTimes(1);
});
