//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What the server does on its own, for as long as something serves it. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { getLogger } from "../telemetry/index.ts";
import { JWT_AUTH } from "../testing/jwt-auth.ts";
import { sdkLogs } from "../testing/sdk-logs.ts";
import { every } from "./background.ts";
import { bootstrapServer } from "./bootstrap.ts";
import type { AppServices } from "./feature.ts";

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("a background service", () => {
  const error = vi.fn();
  const app = { hub: { logger: { error } } } as unknown as AppServices;

  it("runs one at a time, however long that takes, until it is stopped", async () => {
    const finish: (() => void)[] = [];
    const run = vi.fn(() => new Promise<void>((resolve) => void finish.push(resolve)));
    const stop = every("slow", 10, run)(app);
    await vi.advanceTimersByTimeAsync(9999);
    expect(run).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(20_001);
    expect(run).toHaveBeenCalledExactlyOnceWith(app, expect.any(AbortSignal));
    finish[0]?.();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(run).toHaveBeenCalledTimes(2);
    let stopped = false;
    const stopping = stop().then(() => {
      stopped = true;
    });
    await vi.advanceTimersByTimeAsync(20_000);
    expect(stopped).toBe(false);
    finish[1]?.();
    await stopping;
    expect(run).toHaveBeenCalledTimes(2);
  });

  it("keeps the SDK logger name separate from the failing task", async () => {
    const logs = sdkLogs();
    const host = { hub: { logger: getLogger("uterm.background") } } as unknown as AppServices;
    const stop = every(
      "scheduled",
      10,
      async () => {
        throw new Error("private-message");
      },
      { atOnce: true },
    )(host);
    await stop();
    expect(logs).toMatchObject([
      {
        name: "uterm.background",
        background_task: "scheduled",
        message: "background_service_failed",
        error: "Error",
      },
    ]);
  });

  it("begins at once if it is to", async () => {
    const run = vi.fn(async () => {});
    const stop = every("eager", 10, run, { atOnce: true })(app);
    expect(run).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(run).toHaveBeenCalledTimes(2);
    await stop();
    expect(run.mock.lastCall).toMatchObject([app, { aborted: true }]);
  });

  it.each([1e9, Number.POSITIVE_INFINITY, Number.NaN])("waits as long as it can for %d seconds", async (seconds) => {
    const run = vi.fn(async () => {});
    const stop = every("rare", seconds, run)(app);
    await vi.advanceTimersByTimeAsync(2 ** 31 - 2);
    expect(run).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(run).toHaveBeenCalledTimes(1);
    await stop();
  });

  it("goes on after it failed once", async () => {
    const run = vi.fn(async () => {}).mockRejectedValueOnce(new Error("fault"));
    const stop = every("faulty", 1, run)(app);
    await vi.advanceTimersByTimeAsync(2000);
    expect(run).toHaveBeenCalledTimes(2);
    expect(error).toHaveBeenCalledExactlyOnceWith(
      { error: "Error", background_task: "faulty" },
      "background_service_failed",
    );
    await stop();
  });
});

describe("the server's own", () => {
  it("time out what nobody decided, and end with it", async () => {
    let clock = 1_700_000_000;
    const { app, hub } = bootstrapServer({ document: { auth: JWT_AUTH }, now: () => clock });
    hub.approvals.add({
      id: "a",
      workerId: "s",
      submitterId: "alice",
      submitterTenantId: null,
      command: "ls\n",
      status: "pending",
      createdAt: clock,
      expiresAt: clock + 10,
    });
    clock += 11;
    const stop = await app.start();
    await vi.advanceTimersByTimeAsync(29_999);
    expect(hub.approvals.get("a")?.status).toBe("pending");
    await vi.advanceTimersByTimeAsync(1);
    expect(hub.approvals.get("a")?.status).toBe("timeout");
    expect(app.ready).toBe(true);
    await stop();
    expect(app.ready).toBe(false);
    expect(vi.getTimerCount()).toBe(0);
  });
});
