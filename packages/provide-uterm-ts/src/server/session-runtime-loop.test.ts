//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A session that is kept up: what brings it back, what lets it rest, and what it is asked meanwhile. */

import { describe, expect, it } from "vitest";
import { ConnectorRefusedError, type SessionConnector, type WorkerMessage } from "../connectors/index.ts";
import { encodeControlFrame } from "../control-channel/index.ts";
import { EgressBlockedError } from "../egress/index.ts";
import { joinBrowser, joinWorker, WORKER_TOKEN } from "../testing/socket-harness.ts";
import { SessionHub } from "./session-hub.ts";
import { SessionRegistry } from "./session-registry.ts";
import { CONNECTOR_OFFLINE, RETRY_BACKOFF_MS, SessionRuntimes } from "./session-runtime.ts";
import { sessionDefinitionFrom } from "./session-status.ts";
import { disconnectWorker } from "./worker-presence.ts";

const CREATED = "2026-01-01T00:00:00.000Z";

/** A connector that says what it is asked for, and what it was configured with. */
class Fake implements SessionConnector {
  up = false;
  stopped = 0;
  taken: Record<string, unknown> | undefined;
  readonly pending: WorkerMessage[] = [];
  onStart: () => Promise<void> = async () => undefined;
  reconfigure?: (config: Record<string, unknown>) => boolean;
  async start(): Promise<void> {
    await this.onStart();
    this.up = true;
  }
  async stop(): Promise<void> {
    this.up = false;
    this.stopped += 1;
  }
  isConnected(): boolean {
    return this.up;
  }
  async pollMessages(): Promise<WorkerMessage[]> {
    return this.pending.splice(0);
  }
  async handleInput(): Promise<WorkerMessage[]> {
    return [];
  }
  async handleControl(): Promise<WorkerMessage[]> {
    return [];
  }
  async getSnapshot(): Promise<WorkerMessage> {
    return { type: "snapshot", screen: "seed", ts: 1 };
  }
  async getAnalysis(): Promise<string> {
    return "all well";
  }
  async setMode(mode: string): Promise<WorkerMessage[]> {
    return [{ type: "worker_hello", input_mode: mode, ts: 1 }];
  }
  async clear(): Promise<WorkerMessage[]> {
    return [{ type: "snapshot", screen: "cleared", ts: 2 }];
  }
}

/** One session, `w1`, on connectors made one after another by `make`. */
function sessionOf(make: () => SessionConnector, options: { backoffMs?: number[] } = { backoffMs: [1] }) {
  const hub = new SessionHub({ workerToken: WORKER_TOKEN });
  const registry = new SessionRegistry([sessionDefinitionFrom({ session_id: "w1" }, CREATED)], false);
  const runtimes = new SessionRuntimes(registry, hub, { build: () => make(), now: () => 7, ...options });
  const status = () => registry.status("w1");
  const becomes = (state: string) =>
    expect.poll(() => status()?.lifecycle_state, { interval: 1, timeout: 2000 }).toBe(state);
  return { hub, registry, runtimes, status, becomes };
}

describe("a session that fails", () => {
  it("is tried again after ever longer waits", () => {
    expect(RETRY_BACKOFF_MS).toStrictEqual([250, 500, 1000, 2000, 5000]);
  });

  it("stays on the last wait there is, and keeps what went wrong once it is up", async () => {
    let attempts = 0;
    const { runtimes, status, becomes } = sessionOf(
      () => {
        const connector = new Fake();
        attempts += 1;
        connector.onStart = async () => {
          if (attempts < 5) {
            throw new Error(`attempt ${attempts}`);
          }
        };
        return connector;
      },
      { backoffMs: [1, 2] },
    );
    await runtimes.start("w1");
    expect(status()).toMatchObject({ lifecycle_state: "error", connected: false, last_error: "attempt 1" });
    await becomes("running");
    expect(attempts).toBe(5);
    expect(status()).toMatchObject({ connected: true, last_error: "attempt 4" });
    await runtimes.stop("w1");
    expect(status()).toMatchObject({ lifecycle_state: "stopped", connected: false, stopped_at: 7 });
  });

  it.each([
    ["a connector refuses for good", new ConnectorRefusedError("signed out")],
    ["an address is not allowed", new EgressBlockedError("private address")],
  ])("comes to rest when %s", async (_what, error) => {
    let attempts = 0;
    const { runtimes, status } = sessionOf(() => {
      attempts += 1;
      const connector = new Fake();
      connector.onStart = () => Promise.reject(error);
      return connector;
    });
    await runtimes.start("w1");
    expect(status()).toMatchObject({ lifecycle_state: "stopped", last_error: error.message, stopped_at: 7 });
    expect(attempts).toBe(1);
  });

  it("does not quote a secret", async () => {
    const { runtimes, status } = sessionOf(() => {
      const connector = new Fake();
      connector.onStart = () => Promise.reject(new Error("login failed, password=hunter2hunter2"));
      return connector;
    });
    await runtimes.start("w1");
    expect(status()?.last_error).toMatch(/^login failed/);
    expect(status()?.last_error).not.toContain("hunter2");
    await runtimes.stopAll();
  });

  it("is stopped at once between two attempts", async () => {
    const { runtimes, status } = sessionOf(
      () => {
        const connector = new Fake();
        connector.onStart = () => Promise.reject(new Error("down"));
        return connector;
      },
      { backoffMs: [3_600_000] },
    );
    await runtimes.start("w1");
    await runtimes.stop("w1");
    expect(status()).toMatchObject({ lifecycle_state: "stopped", last_error: "down" });
  });

  it("does not wait for a connector that is still starting, and lets go of it later", async () => {
    let arrive: () => void = () => undefined;
    const connector = new Fake();
    connector.onStart = () =>
      new Promise((resolve) => {
        arrive = resolve;
      });
    const { runtimes, status } = sessionOf(() => connector);
    void runtimes.start("w1");
    await runtimes.stop("w1");
    expect(status()?.lifecycle_state).toBe("stopped");
    expect(connector.stopped).toBe(0);
    arrive();
    await runtimes.stopAll();
    expect(connector.stopped).toBe(1);
  });

  it("has nothing to let go of when the connector it did not wait for never came up", async () => {
    let fail: (error: Error) => void = () => undefined;
    const connector = new Fake();
    connector.onStart = () =>
      new Promise((_resolve, reject) => {
        fail = reject;
      });
    const { runtimes, status } = sessionOf(() => connector);
    void runtimes.start("w1");
    await runtimes.stop("w1");
    fail(new Error("too late"));
    await runtimes.stopAll();
    expect(connector.stopped).toBe(0);
    expect(status()?.last_error).toBeNull();
  });

  it("starts once more when it is started while it stops", async () => {
    let built = 0;
    const { runtimes, status } = sessionOf(() => {
      built += 1;
      return new Fake();
    });
    await runtimes.start("w1");
    const stopping = runtimes.stop("w1");
    await runtimes.start("w1");
    await stopping;
    expect(status()).toMatchObject({ lifecycle_state: "running", stopped_at: null });
    expect(built).toBe(2);
    await runtimes.stopAll();
  });

  it("is stopped even when nobody had started it", async () => {
    const { runtimes, status } = sessionOf(() => new Fake());
    await runtimes.stop("w1");
    expect(status()).toMatchObject({ lifecycle_state: "stopped", stopped_at: 7 });
  });
});

describe("a session whose connection the hub ends", () => {
  it("comes back on the same connector, and its browsers are told of both", async () => {
    let built = 0;
    const { hub, runtimes, status, becomes } = sessionOf(
      () => {
        built += 1;
        return new Fake();
      },
      { backoffMs: [50] },
    );
    await runtimes.start("w1");
    const browser = await joinBrowser(hub);
    browser.news();

    expect(await disconnectWorker(hub, "w1")).toBe(true);
    expect(browser.news()).toMatchObject([{ type: "worker_disconnected", worker_id: "w1" }]);
    await becomes("error");
    expect(status()?.connected).toBe(false);
    await becomes("running");
    expect(browser.news()).toMatchObject([{ type: "worker_connected" }, { type: "snapshot", screen: "seed" }]);
    expect(built).toBe(1);

    await runtimes.stop("w1");
    expect(browser.news()).toMatchObject([{ type: "worker_disconnected" }]);
    await browser.leave();
  });

  it("notices that another worker has its place when it has something to say", async () => {
    const connector = new Fake();
    const { hub, runtimes, becomes } = sessionOf(() => connector, { backoffMs: [3_600_000] });
    await runtimes.start("w1");
    const browser = await joinBrowser(hub);
    const other = await joinWorker(hub);
    browser.news();
    connector.pending.push({ type: "term", data: "late" });
    await becomes("error");
    expect(browser.news()).toEqual([]);
    await runtimes.stop("w1");
    await other.leave();
    await browser.leave();
  });

  it("has nobody to take off when no worker is there", async () => {
    const { hub } = sessionOf(() => new Fake());
    expect(await disconnectWorker(hub, "w1")).toBe(false);
  });

  it("takes no more frames once it is ended", async () => {
    const connector = new Fake();
    const { hub, runtimes } = sessionOf(() => connector, { backoffMs: [3_600_000] });
    await runtimes.start("w1");
    const socket = hub.registry.get("w1")?.workerWs;
    await disconnectWorker(hub, "w1");
    let asked = 0;
    connector.getSnapshot = async () => {
      asked += 1;
      return { type: "snapshot", screen: "", ts: 1 };
    };
    await socket?.sendText(encodeControlFrame({ type: "snapshot_req" }));
    expect(asked).toBe(0);
    await runtimes.stopAll();
  });
});

describe("what a session is asked while it runs", () => {
  it("shows its browsers what clearing it came to", async () => {
    const { hub, runtimes } = sessionOf(() => new Fake());
    await runtimes.start("w1");
    const browser = await joinBrowser(hub);
    browser.news();
    await runtimes.clear("w1");
    expect(browser.news()).toMatchObject([{ type: "snapshot", screen: "cleared" }]);
    await runtimes.stopAll();
    await runtimes.clear("w1");
    await browser.leave();
  });

  it("says how it is, or that it has no connector", async () => {
    const { runtimes } = sessionOf(() => new Fake());
    expect(await runtimes.analyze("w1")).toBe(CONNECTOR_OFFLINE);
    await runtimes.start("w1");
    expect(await runtimes.analyze("w1")).toBe("all well");
    await runtimes.stopAll();
  });

  it("owes a restart for settings its connector cannot take as it runs, until it had one", async () => {
    const connector = new Fake();
    const { registry, runtimes, status } = sessionOf(() => connector);
    const changed = sessionDefinitionFrom({ session_id: "w1", connector_config: { shell: "x" } }, CREATED);
    runtimes.reconfigure(changed);
    expect(status()?.config_pending_restart).toBe(false);

    await runtimes.start("w1");
    runtimes.reconfigure(changed);
    expect(status()?.config_pending_restart).toBe(true);

    let taken: unknown;
    connector.reconfigure = (config) => {
      taken = config;
      return true;
    };
    runtimes.reconfigure(changed);
    expect(taken).toMatchObject({ shell: "x", input_mode: "open" });
    expect(status()?.config_pending_restart).toBe(false);

    registry.setState("w1", { config_pending_restart: true });
    await runtimes.stop("w1");
    expect(status()?.config_pending_restart).toBe(false);
  });
});
