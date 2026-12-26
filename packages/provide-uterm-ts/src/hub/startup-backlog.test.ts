//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a browser is told of what was broadcast while it was being greeted. */

import { beforeEach, describe, expect, it } from "vitest";
import { ControlFrameDecoder } from "../control-channel/index.ts";
import { loadGolden } from "../testing/golden.ts";
import {
  BacklogTooLongError,
  type BrowserRole,
  CLOSE_TOO_SLOW,
  type ConnectionHubCallbacks,
  ConnectionManager,
  encodeBrowserFrame,
  MessageRouter,
  type OutputRules,
  type RouterHubCallbacks,
  type StartupBacklog,
  WorkerRegistry,
  type WorkerTermState,
} from "./index.ts";
import type { Connection } from "./models.ts";

type Frame = Record<string, unknown>;

const golden = loadGolden<{
  connecting: {
    name: string;
    screen: boolean;
    frames: [kind: string, characters: number][];
    got: (number | string)[];
    closed: [number, string] | null;
    asked: number;
  }[];
  connecting_policy: { role: BrowserRole; fail: boolean; frames: Frame[]; got: (Frame | string)[]; ended: boolean }[];
}>("slowbrowser_golden.json");

const WORKER = "w1";

/** A browser that keeps what it was sent. */
class FakeBrowser {
  readonly sent: string[] = [];
  /** What happens before it takes a frame. */
  before: () => Promise<void> = async () => undefined;

  async sendText(payload: string): Promise<void> {
    await this.before();
    this.sent.push(payload);
  }

  /** What it got; output that is one after the other as one. */
  get got(): (Frame | string)[] {
    const decoder = new ControlFrameDecoder({ maxControlPayloadBytes: 2 ** 22 });
    const got: (Frame | string)[] = [];
    for (const chunk of this.sent.flatMap((payload) => decoder.feed(payload))) {
      const last = got.at(-1);
      if (chunk.kind === "control") {
        got.push(chunk.control);
      } else if (typeof last === "string") {
        got[got.length - 1] = last + chunk.data;
      } else {
        got.push(chunk.data);
      }
    }
    return got;
  }
}

/** One fake standing in for both hub surfaces, so they share the same state. */
class FakeHub implements RouterHubCallbacks, ConnectionHubCallbacks {
  readonly registry = new WorkerRegistry<WorkerTermState>();
  readonly startupPendingBrowsers = new Set<Connection>();
  readonly startupPendingFrames = new Map<Connection, StartupBacklog>();
  outputRules?: OutputRules;
  maxWorkers = 100;
  maxConnectionsPerPrincipal = 100;
  /** For whom the workers were asked for a new screen. */
  readonly asked: [string, Connection][] = [];

  isHijacked = () => false;
  isDashboardHijackActive = () => false;
  hasValidRestLease = () => false;
  removeDeadBrowsers = async () => false;

  async requestScreenFor(workerId: string, ws: Connection): Promise<void> {
    this.asked.push([workerId, ws]);
  }
}

let hub: FakeHub;
let router: MessageRouter;
let connections: ConnectionManager;
let browser: FakeBrowser;
const state = () => hub.registry.require(WORKER);
const register = (role: BrowserRole = "viewer") =>
  connections.registerBrowser(WORKER, browser, role, { deferBroadcast: true });
const greeted = () => connections.activateBrowserBroadcasts(WORKER, browser);
const print = (data: string) => router.broadcast(WORKER, { type: "term", data });

beforeEach(() => {
  hub = new FakeHub();
  router = new MessageRouter({ hub });
  connections = new ConnectionManager({ hub, now: () => 0 });
  browser = new FakeBrowser();
});

/** A frame of so many characters as it is sent, which says its number. */
function frame(number: number, kind: string, characters: number): Frame {
  if (kind === "term" || kind === "live") {
    return { type: "term", data: `${number}|`.padEnd(characters, ".").slice(0, Math.max(characters, 2)) };
  }
  const channel = kind === "http_req" ? { _channel: "http" } : {};
  const bare = encodeBrowserFrame({ type: kind, ...channel, x: `${number}|` }).length;
  return { type: kind, ...channel, x: `${number}|${".".repeat(characters - bare)}` };
}

/** The numbers of the frames in what a browser got. */
const numbers = (got: (Frame | string)[]): (number | string)[] =>
  got.flatMap((one) => {
    if (typeof one === "string") {
      return [...one.matchAll(/(\d+)\|/g)].map(([, number]) => Number(number));
    }
    if (one.type === "hijack_state") {
      return ["hijack_state"];
    }
    const [number] = String(one.x).split("|");
    return [number === "last" ? "last screen" : Number(number)];
  });

describe("a browser that is being greeted", () => {
  it.each(golden.connecting)("is told what the reference tells it: $name", async (row) => {
    await register();
    if (row.screen) {
      state().lastSnapshot = { x: "last|" };
    }
    let closed: [number, string] | null = null;
    const greet = () =>
      greeted().catch((error: BacklogTooLongError) => {
        closed = [error.code, error.message];
      });
    let isGreeted = false;
    for (const [number, [kind, characters]] of row.frames.entries()) {
      if (kind === "live") {
        await greet();
        isGreeted = true;
      }
      if (kind === "hijack_state") {
        await router.broadcastHijackState(WORKER);
        continue;
      }
      const told = frame(number, kind, characters);
      if (kind === "snapshot") {
        state().lastSnapshot = told;
      }
      await router.broadcast(WORKER, told);
    }
    if (!isGreeted) {
      expect(browser.sent).toEqual([]);
      await greet();
    }
    expect({ got: numbers(browser.got), closed, asked: hub.asked.length }).toEqual({
      got: row.got,
      closed: row.closed,
      asked: row.asked,
    });
  });

  it.each(golden.connecting_policy)(
    "reads what its policy leaves: $role, which fails: $fail, $frames.length",
    async (row) => {
      hub.outputRules = async ({ role, workerId, ws }) => {
        expect([workerId, ws]).toEqual([WORKER, browser]);
        if (row.fail) {
          throw new Error("no answer");
        }
        return role === "viewer" ? [{ pattern: "SECRET", replacement: "[X]" }] : [];
      };
      await register(row.role);
      for (const told of row.frames) {
        await router.broadcast(WORKER, told);
      }
      await (row.ended ? expect(greeted()).rejects.toThrow("no answer") : greeted());
      expect(browser.got).toEqual(row.got);
    },
  );

  it("hears what is broadcast from there on", async () => {
    await register();
    await greeted();
    await print("now");
    expect(browser.got).toEqual(["now"]);
    expect(hub.startupPendingBrowsers.size).toBe(0);
  });

  it("gets what is broadcast while it is told behind what it is told", async () => {
    await register();
    await print("a");
    await print("b");
    let isLate = true;
    browser.before = async () => {
      if (isLate) {
        isLate = false;
        await print("c");
      }
    };
    await greeted();
    expect(browser.sent).toEqual(["a", "b", "c"]);
  });

  it("is one of several, each with what it missed itself", async () => {
    await register();
    await print("a");
    const other = new FakeBrowser();
    await connections.registerBrowser(WORKER, other, "viewer", { deferBroadcast: true });
    await print("b");
    await greeted();
    await connections.activateBrowserBroadcasts(WORKER, other);
    expect([browser.got, other.got]).toEqual([["ab"], ["b"]]);
  });

  it("misses nothing that is not for it, and nobody else misses anything", async () => {
    await register();
    const [watcher, greetedOne] = [Object.assign(new FakeBrowser(), { onlyWatches: true }), new FakeBrowser()];
    await connections.registerBrowser(WORKER, watcher, "viewer", { deferBroadcast: true });
    await connections.registerBrowser(WORKER, greetedOne, "viewer", { deferBroadcast: true });
    await connections.activateBrowserBroadcasts(WORKER, greetedOne);
    await router.broadcast(WORKER, { type: "fanout_input", data: "ls" });
    expect([...hub.startupPendingFrames.keys()]).toEqual([browser]);
  });

  it("is told a frame as it is when no rule is for it", async () => {
    hub.outputRules = async () => [];
    await register();
    await router.broadcast(WORKER, { type: "analysis", raw: "x" });
    await greeted();
    expect(browser.got).toEqual([{ type: "analysis", raw: "x" }]);
  });

  it("leaves nothing when it disconnects", async () => {
    await register();
    await print("a");
    connections.cleanupBrowserDisconnect(WORKER, browser, false);
    expect(hub.startupPendingFrames.has(browser)).toBe(false);
    expect(hub.startupPendingBrowsers.has(browser)).toBe(false);
  });

  it("is told nothing more when it does not take what it missed", async () => {
    // It stays pending, which no broadcast is sent to.
    await register();
    state().lastSnapshot = { x: "last|" };
    await print("a".repeat(2 ** 20 + 1));
    browser.before = async () => {
      await print("b");
      throw new Error("socket closed");
    };
    await greeted();
    expect(browser.sent).toEqual([]);
    expect(hub.startupPendingBrowsers.has(browser)).toBe(true);
    expect(hub.startupPendingFrames.has(browser)).toBe(false);
    expect(hub.asked).toEqual([]);
  });

  it("asks its own worker for a screen in place of the output it lost", async () => {
    await register();
    state().lastSnapshot = { screen: "last" };
    await print("a".repeat(2 ** 20 + 1));
    await greeted();
    expect(browser.got).toEqual([{ type: "snapshot", screen: "last" }]);
    expect(hub.asked).toEqual([[WORKER, browser]]);
  });

  it("is refused under a name that says why", () => {
    const error = new BacklogTooLongError();
    expect([error.name, error.code]).toEqual(["BacklogTooLongError", CLOSE_TOO_SLOW]);
  });
});
