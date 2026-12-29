//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Sessions that come and go at awkward moments. */

import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionConnector } from "../connectors/index.ts";
import { InMemoryRecordingStore } from "../recording/index.ts";
import { getLogger } from "../telemetry/index.ts";
import { joinBrowser } from "../testing/socket-harness.ts";
import { registerHostedConnectors } from "./connect/index.ts";
import { SessionHub } from "./session-hub.ts";
import { SessionLifecycle, type SessionLifecycleOptions } from "./session-lifecycle.ts";
import { SessionRegistry } from "./session-registry.ts";
import { SessionRuntimes } from "./session-runtime.ts";
import { sessionDefinitionFrom } from "./session-status.ts";

beforeAll(() => registerHostedConnectors(getLogger("test")));

/** A store that says when it puts a recording aside. */
class Store extends InMemoryRecordingStore {
  readonly retired: string[] = [];
  before: () => Promise<void> = async () => undefined;
  override async retireSession(sessionId: string): Promise<void> {
    await this.before();
    this.retired.push(sessionId);
    await super.retireSession(sessionId);
  }
}

function build(options: Partial<SessionLifecycleOptions> = {}) {
  const registry = new SessionRegistry([], false);
  const store = new Store();
  const hub: SessionHub = new SessionHub({ onBrowsersGone: (id) => sessions.browsersGone(id) });
  const runtimes = new SessionRuntimes(registry, hub, { recordingStore: store });
  const sessions: SessionLifecycle = new SessionLifecycle({ registry, hub, runtimes, ...options });
  return { registry, store, hub, runtimes, sessions };
}

/** Something to wait on, and what lets it go on. */
function gate() {
  let open!: () => void;
  const opened = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { opened, open };
}

describe("a name that is wanted again", () => {
  it("is free once its last session has put its recording aside", async () => {
    const { sessions, store, registry } = build();
    await sessions.create({ session_id: "a" });
    store.retired.length = 0;
    const { opened, open } = gate();
    store.before = () => opened;
    const removing = sessions.remove("a");
    // Another call for the same finds nothing left to do.
    await sessions.remove("a");
    const again = sessions.create({ session_id: "a", display_name: "second" });
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(registry.definition("a")).toBeUndefined();
    open();
    await removing;
    expect(await again).toMatchObject({ display_name: "second" });
    // Once as the old one went, and once for whatever else was left under it.
    expect(store.retired).toEqual(["a", "a"]);
  });

  it("is refused when that takes too long", async () => {
    const { sessions, store } = build({ reservedIdWaitMs: 5 });
    await sessions.create({ session_id: "a" });
    const { opened, open } = gate();
    store.before = () => opened;
    const removing = sessions.remove("a");
    await expect(sessions.create({ session_id: "a" })).rejects.toThrow("session is being deleted: a");
    open();
    await removing;
    await sessions.create({ session_id: "a" });
  });

  it("goes to one of two that ask at once", async () => {
    const { sessions, registry } = build();
    const both = await Promise.allSettled([
      sessions.create({ session_id: "a", display_name: "first" }),
      sessions.create({ session_id: "a", display_name: "second" }),
    ]);
    expect(both.map((one) => one.status)).toEqual(["fulfilled", "rejected"]);
    expect(registry.definition("a")?.display_name).toBe("first");
  });

  it("is let go of when a recording cannot be put aside", async () => {
    const { sessions, store } = build();
    store.before = async () => {
      throw new Error("disk full");
    };
    await expect(sessions.create({ session_id: "a" })).rejects.toThrow("disk full");
    store.before = async () => undefined;
    await sessions.create({ session_id: "a" });
    store.before = async () => {
      throw new Error("disk full");
    };
    await expect(sessions.remove("a")).rejects.toThrow("disk full");
    store.before = async () => undefined;
    await sessions.create({ session_id: "a" });
  });

  it("does not take the last room twice", async () => {
    const { sessions, registry } = build({ maxSessions: 1 });
    const both = await Promise.allSettled([sessions.create({ session_id: "a" }), sessions.create({ session_id: "b" })]);
    expect(both.map((one) => one.status)).toEqual(["fulfilled", "rejected"]);
    expect(registry.size).toBe(1);
  });
});

describe("a session that hangs as it stops", () => {
  it("gives its name back all the same, and says nothing of the next one", async () => {
    const said: string[] = [];
    const quiet = () => undefined;
    const logger = {
      trace: quiet,
      debug: quiet,
      info: quiet,
      error: quiet,
      warn: (_: unknown, m?: string) => said.push(`${m}`),
    };
    const { sessions, runtimes, registry } = build({
      removalStopTimeoutMs: 5,
      logger: { ...logger, child: () => logger as never } as never,
    });
    await sessions.create({ session_id: "a" });
    await runtimes.start("a");
    const { opened, open } = gate();
    const connector = runtimes.connector("a") as SessionConnector;
    const stop = connector.stop.bind(connector);
    connector.stop = async () => {
      await opened;
      await stop();
    };
    // What is wrong once nobody waits any more is nobody's to hear.
    const realStop = runtimes.stop.bind(runtimes);
    vi.spyOn(runtimes, "stop").mockImplementationOnce(async (id) => {
      await realStop(id);
      throw new Error("too late");
    });
    await sessions.remove("a");
    expect(said).toEqual(["session_removal_stop_timed_out"]);
    await sessions.create({ session_id: "a" });
    await runtimes.start("a");
    open();
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(registry.status("a")?.lifecycle_state).toBe("running");
    await runtimes.stopAll();
  });
});

describe("a change", () => {
  it("that a connector cannot use leaves everything as it was", async () => {
    const { sessions, runtimes, registry } = build();
    await sessions.create({ session_id: "a" });
    await runtimes.start("a");
    const connector = runtimes.connector("a") as SessionConnector;
    connector.reconfigure = () => {
      throw new Error("cols is no number");
    };
    const change = { connector_config: { cols: "wide" }, display_name: "new" };
    await expect(sessions.update("a", change)).rejects.toThrow("connector_config rejected: cols is no number");
    expect(registry.definition("a")).toMatchObject({ connector_config: {}, display_name: "a" });
    await runtimes.stopAll();
  });

  it("of a session that has gone meanwhile is refused", async () => {
    const { opened, open } = gate();
    const { sessions } = build({
      resolve: async () => {
        await opened;
        return ["8.8.8.8"];
      },
    });
    const config = { host: "8.8.8.8" };
    await sessions.create({ session_id: "a", connector_type: "telnet", connector_config: config });
    const changing = sessions.update("a", { connector_config: { host: "far.example" } });
    await sessions.remove("a");
    open();
    await expect(changing).rejects.toThrow("unknown session: a");
    expect(() => sessions.start("a")).toThrow("unknown session: a");
  });
});

describe("an ephemeral session", () => {
  beforeEach(() => void vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] }));
  afterEach(() => void vi.useRealTimers());

  /** One of them, with a browser that has just left. */
  async function abandoned(ephemeral = true) {
    const built = build();
    await built.sessions.create({ session_id: "w1", ephemeral });
    built.registry.setState("w1", {});
    return built;
  }

  it("goes a while after its last browser, and any other stays", async () => {
    const { sessions, registry } = await abandoned();
    sessions.browsersGone("w1");
    await vi.advanceTimersByTimeAsync(4_999);
    expect(registry.size).toBe(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(registry.size).toBe(0);
    const other = await abandoned(false);
    other.sessions.browsersGone("w1");
    await vi.advanceTimersByTimeAsync(5_000);
    expect(other.registry.size).toBe(1);
    other.sessions.browsersGone("nobody");
  });

  it("stays when a browser is back, and waits anew when that one leaves", async () => {
    const { sessions, registry, hub } = await abandoned();
    sessions.browsersGone("w1");
    vi.useRealTimers();
    const browser = await joinBrowser(hub);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    sessions.browsersGone("w1");
    await vi.advanceTimersByTimeAsync(5_000);
    expect(registry.size).toBe(1);
    vi.useRealTimers();
    await browser.leave();
    sessions.close();
  });

  it("leaves another of its name alone", async () => {
    const { sessions, registry } = await abandoned();
    sessions.browsersGone("w1");
    await sessions.remove("w1");
    await sessions.create({ session_id: "w1", ephemeral: true });
    await vi.advanceTimersByTimeAsync(5_000);
    expect(registry.size).toBe(1);
  });

  it("waits no longer once the server closes", async () => {
    const { sessions, registry } = await abandoned();
    sessions.browsersGone("w1");
    sessions.close();
    await vi.advanceTimersByTimeAsync(5_000);
    expect(registry.size).toBe(1);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("that cannot be removed is no fault that ends the server", async () => {
    const { sessions, store, registry } = await abandoned();
    store.before = async () => {
      throw new Error("disk full");
    };
    sessions.browsersGone("w1");
    await vi.advanceTimersByTimeAsync(5_000);
    expect(registry.size).toBe(0);
  });
});

describe("a session that is made", () => {
  it("is what it says, with what it leaves out as it comes", () => {
    const entry = sessionDefinitionFrom({ session_id: "a" }, "x");
    expect(entry.ephemeral).toBe(false);
  });

  it("is seen by those the server says when it does not say, and tells when it goes", async () => {
    const gone: string[] = [];
    const { sessions, registry } = build({ defaultVisibility: "private" });
    sessions.onRemoved.push((id) => gone.push(id));
    expect((await sessions.create({ session_id: "a" })).visibility).toBe("private");
    expect((await sessions.create({ session_id: "b", visibility: "public" })).visibility).toBe("public");
    await sessions.create({ session_id: "c", display_name: null, owner: 7, recording_enabled: 1, auto_start: "" });
    expect(registry.definition("c")).toMatchObject({
      display_name: "None",
      owner: "7",
      recording_enabled: true,
      auto_start: false,
    });
    await sessions.remove("a");
    expect(gone).toEqual(["a"]);
  });
});
