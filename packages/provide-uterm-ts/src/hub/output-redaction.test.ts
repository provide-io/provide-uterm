//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What an output policy leaves of the frames a browser is sent: live, held
 * through its startup window, and handed over as it joins.
 */

import { describe, expect, it } from "vitest";
import { ControlFrameDecoder } from "../control-channel/index.ts";
import type { RedactionRule } from "../redaction/index.ts";
import { loadGolden } from "../testing/golden.ts";
import {
  type BrowserRole,
  type ConnectionHubCallbacks,
  ConnectionManager,
  extractPromptId,
  MessageRouter,
  type OutputRules,
  type RouterHubCallbacks,
  redactEventsForRecipient,
  redactForRecipient,
  redactFrameFields,
  redactTextsForRecipient,
  type StartupBacklog,
  WorkerRegistry,
  type WorkerTermState,
} from "./index.ts";
import type { Connection, WorkerSocket } from "./models.ts";

type Frame = Record<string, unknown>;

interface StartupRow {
  name: string;
  role: BrowserRole;
  policy: Record<string, RedactionRule[]> | null;
  broadcast: Frame[];
  released: Frame[];
}

interface HijackRow {
  name: string;
  role: BrowserRole;
  policy: Record<string, RedactionRule[]> | null;
  stored: Frame;
  snapshot: Frame;
  prompt_id: string;
}

const { startup_window: rows, hijack_snapshot: hijackRows } = loadGolden<{
  startup_window: StartupRow[];
  hijack_snapshot: HijackRow[];
}>("security_output_golden.json");

const WORKER = "w1";
const RULES: RedactionRule[] = [{ pattern: "SECRET-[0-9]+", replacement: "[hidden]" }];
const SCREEN: Frame = { type: "snapshot", screen: "token SECRET-1", ts: 1 };

class FakeBrowser {
  readonly sent: string[] = [];

  async sendText(payload: string): Promise<void> {
    this.sent.push(payload);
  }

  frames(): Frame[] {
    const decoder = new ControlFrameDecoder({});
    return this.sent.flatMap((payload) => decoder.feed(payload)).map((event) => (event as { control: Frame }).control);
  }
}

class FakeHub implements RouterHubCallbacks, ConnectionHubCallbacks {
  readonly registry = new WorkerRegistry<WorkerTermState>();
  readonly startupPendingBrowsers = new Set<Connection>();
  readonly startupPendingFrames = new Map<Connection, StartupBacklog>();
  readonly outputRules?: OutputRules;
  maxWorkers = 100;
  maxConnectionsPerPrincipal = 1;

  constructor(outputRules?: OutputRules) {
    if (outputRules !== undefined) {
      this.outputRules = outputRules;
    }
  }

  async requestScreenFor(): Promise<void> {}

  isHijacked(): boolean {
    return false;
  }

  isDashboardHijackActive(): boolean {
    return false;
  }

  hasValidRestLease(): boolean {
    return false;
  }

  async removeDeadBrowsers(): Promise<boolean> {
    return false;
  }
}

function build(outputRules?: OutputRules) {
  const hub = new FakeHub(outputRules);
  return { hub, router: new MessageRouter({ hub }), connections: new ConnectionManager({ hub, now: () => 0 }) };
}

/** Viewers read redacted output; everyone else reads it as it is. */
const viewersOnly: OutputRules = async ({ role }) => (role === "viewer" ? RULES : []);

const refusing: OutputRules = async () => {
  throw new Error("policy unavailable");
};

describe("a screen held through a browser's startup window", () => {
  it("replays every row", () => {
    expect(rows).toHaveLength(6);
  });

  it.each(rows)("$name", async ({ role, policy, broadcast, released }) => {
    const outputRules: OutputRules | undefined =
      policy === null ? undefined : async (to) => policy[to.role ?? ""] ?? [];
    const { router, connections } = build(outputRules);
    const browser = new FakeBrowser();
    await connections.registerBrowser(WORKER, browser, role, { deferBroadcast: true });
    for (const frame of broadcast) {
      await router.broadcast(WORKER, frame);
    }

    await connections.activateBrowserBroadcasts(WORKER, browser);

    expect(browser.frames()).toEqual(released);
  });

  it("is not sent at all when the policy cannot be read", async () => {
    const { hub, router, connections } = build();
    const browser = new FakeBrowser();
    await connections.registerBrowser(WORKER, browser, "viewer", { deferBroadcast: true });
    await router.broadcast(WORKER, SCREEN);
    const failing = new ConnectionManager({ hub: Object.assign(hub, { outputRules: refusing }) });

    await expect(failing.activateBrowserBroadcasts(WORKER, browser)).rejects.toThrow("policy unavailable");
    expect(browser.sent).toEqual([]);
  });

  it("asks about the browser it is for", async () => {
    const asked: unknown[] = [];
    const { router, connections } = build(async (to) => {
      asked.push(to);
      return [];
    });
    const browser = new FakeBrowser();
    await connections.registerBrowser(WORKER, browser, "operator", { deferBroadcast: true });
    await router.broadcast(WORKER, { type: "presence_leave", user_id: "u" });
    await router.broadcast(WORKER, SCREEN);
    asked.length = 0;

    await connections.activateBrowserBroadcasts(WORKER, browser);

    // Once: only the screen is terminal output.
    expect(asked).toEqual([{ workerId: WORKER, ws: browser, role: "operator" }]);
  });
});

describe("the screen a joining browser is handed", () => {
  it("is redacted for its role, and the stored one is left alone", async () => {
    const { hub, connections } = build(viewersOnly);
    await connections.registerBrowser(WORKER, new FakeBrowser(), "admin");
    const state = hub.registry.get(WORKER) as WorkerTermState;
    state.lastSnapshot = SCREEN;

    const viewer = await connections.registerBrowser(WORKER, new FakeBrowser(), "viewer");
    const admin = await connections.registerBrowser(WORKER, new FakeBrowser(), "admin");

    expect(viewer.initialSnapshot).toEqual({ type: "snapshot", screen: "token [hidden]", ts: 1 });
    expect(admin.initialSnapshot).toEqual(SCREEN);
    expect(state.lastSnapshot.screen).toBe("token SECRET-1");
  });

  it("is redacted even when it was stored without saying what it is", async () => {
    const { hub, connections } = build(viewersOnly);
    await connections.registerBrowser(WORKER, new FakeBrowser(), "admin");
    (hub.registry.get(WORKER) as WorkerTermState).lastSnapshot = { screen: "SECRET-1" };

    const { initialSnapshot } = await connections.registerBrowser(WORKER, new FakeBrowser(), "viewer");

    expect(initialSnapshot).toEqual({ type: "snapshot", screen: "[hidden]" });
  });

  it("joins nobody when the policy cannot be read, and holds no quota", async () => {
    const { hub, connections } = build(refusing);
    // Nothing to hand over, so nothing to ask about.
    const first = new FakeBrowser();
    await connections.registerBrowser(WORKER, first, "viewer");
    const state = hub.registry.get(WORKER) as WorkerTermState;
    state.lastSnapshot = SCREEN;
    const alice = () => Object.assign(new FakeBrowser(), { state: { utermPrincipal: { subjectId: "alice" } } });

    for (let attempt = 0; attempt < 2; attempt += 1) {
      const joining = connections.registerBrowser(WORKER, alice(), "viewer", { deferBroadcast: true });
      await expect(joining).rejects.toThrow("policy unavailable");
    }
    expect([...state.browsers.keys()]).toEqual([first]);
    expect(hub.startupPendingBrowsers.size).toBe(0);
  });
});

describe("the screen a lease holder reads", () => {
  it("replays every row", () => expect(hijackRows).toHaveLength(4));

  // At the library: this port's server is given no output policy to apply.
  it.each(hijackRows)("$name", async ({ role, policy, stored, snapshot, prompt_id }) => {
    const outputRules: OutputRules | undefined =
      policy === null ? undefined : async (to) => policy[to.role ?? ""] ?? [];
    const held = { ...stored, event_seq: 1 };
    const before = structuredClone(held);

    const served = await redactForRecipient(outputRules, held, { workerId: WORKER, ws: new FakeBrowser(), role });

    expect(served).toEqual(snapshot);
    expect(extractPromptId(served)).toBe(prompt_id);
    expect(held).toEqual(before);
  });
});

describe("live output under a policy", () => {
  it("is redacted per role, asking once for each", async () => {
    const asked: (string | undefined)[] = [];
    const { router, connections } = build(async (to) => {
      asked.push(to.role);
      return viewersOnly(to);
    });
    const [one, two, admin] = [new FakeBrowser(), new FakeBrowser(), new FakeBrowser()];
    await connections.registerBrowser(WORKER, one, "viewer");
    await connections.registerBrowser(WORKER, two, "viewer");
    await connections.registerBrowser(WORKER, admin, "admin");
    asked.length = 0;

    await router.broadcast(WORKER, { type: "term", data: "SECRET-7" });

    expect([one.sent, two.sent, admin.sent]).toEqual([["[hidden]"], ["[hidden]"], ["SECRET-7"]]);
    expect(asked).toEqual(["viewer", "admin"]);
  });

  it("reaches nobody when the policy cannot be read", async () => {
    const { hub, connections } = build();
    const browser = new FakeBrowser();
    await connections.registerBrowser(WORKER, browser, "viewer");
    const router = new MessageRouter({ hub: Object.assign(hub, { outputRules: refusing }) });

    await expect(router.broadcast(WORKER, SCREEN)).rejects.toThrow("policy unavailable");
    expect(browser.sent).toEqual([]);
  });

  it("does not consult the policy for frames that carry no output", async () => {
    const { hub, connections } = build();
    const browser = new FakeBrowser();
    await connections.registerBrowser(WORKER, browser, "viewer");
    const router = new MessageRouter({ hub: Object.assign(hub, { outputRules: refusing }) });
    const frame = { type: "presence_leave", user_id: "SECRET-1" };

    await router.broadcast(WORKER, frame);

    expect(browser.frames()).toEqual([frame]);
  });

  it("drops a screen that was superseded while the policy was read", async () => {
    const { hub, router, connections } = build(async () => {
      state.lastSnapshot = { ...SCREEN, event_seq: 2 };
      return RULES;
    });
    const browser = new FakeBrowser();
    await connections.registerBrowser(WORKER, browser, "viewer");
    const state = hub.registry.get(WORKER) as WorkerTermState;
    const worker = {} as WorkerSocket;
    state.workerWs = worker;
    state.lastSnapshot = { ...SCREEN, event_seq: 1 };

    await router.broadcast(WORKER, state.lastSnapshot, worker, 1);

    expect(browser.sent).toEqual([]);
  });
});

describe("the fields of a frame that carry terminal output", () => {
  it.each([
    [
      "terminal data",
      { type: "term", data: "SECRET-1", id: "SECRET-1" },
      { type: "term", data: "[hidden]", id: "SECRET-1" },
    ],
    [
      "a screen's nested prompt",
      { type: "snapshot", screen: "SECRET-1", raw_tail: null, prompt_detected: { groups: ["SECRET-2", 3] } },
      { type: "snapshot", screen: "[hidden]", raw_tail: null, prompt_detected: { groups: ["[hidden]", 3] } },
    ],
    [
      "an analysis with text beside it",
      { type: "analysis", formatted: "SECRET-1", raw: "SECRET-2" },
      { type: "analysis", formatted: "[hidden]", raw: "[hidden]" },
    ],
    [
      "an analysis with structure beside it",
      { type: "analysis", formatted: "x", raw: { deep: ["SECRET-2"] } },
      { type: "analysis", formatted: "x", raw: { deep: ["[hidden]"] } },
    ],
    ["an analysis with neither", { type: "analysis", raw: null }, { type: "analysis", formatted: "", raw: null }],
    ["absent text", { type: "term" }, { type: "term", data: "" }],
    ["a screen with nothing in it", { type: "snapshot" }, { type: "snapshot", screen: "" }],
    ["any other frame", { type: "hello", screen: "SECRET-1" }, { type: "hello", screen: "SECRET-1" }],
  ])("%s", (_name, frame, expected) => {
    const before = structuredClone(frame);
    expect(redactFrameFields(frame, RULES)).toEqual(expected);
    expect(frame).toEqual(before);
  });
});

describe("texts from outside a frame", () => {
  const recipient = { workerId: "w1", ws: {}, role: "viewer" } as never;

  it("are redacted by rules that are asked for once", async () => {
    let asked = 0;
    const rules: OutputRules = async () => {
      asked += 1;
      return [{ pattern: "SECRET-[0-9]", replacement: "[hidden]" }];
    };
    expect(await redactTextsForRecipient(rules, ["a SECRET-1", "b", "SECRET-2"], recipient)).toEqual([
      "a [hidden]",
      "b",
      "[hidden]",
    ]);
    expect(asked).toBe(1);
  });

  it("are as they were without a policy, or rules of it", async () => {
    const texts = ["SECRET-1"];
    expect(await redactTextsForRecipient(undefined, texts, recipient)).toBe(texts);
    expect(await redactTextsForRecipient(async () => [], texts, recipient)).toBe(texts);
  });
});

describe("stored events", () => {
  const recipient = (onlyWatches: boolean) => ({ workerId: "w1", ws: { onlyWatches }, role: "viewer" }) as never;
  const HOLD = { type: "terminal.fanout.hold", data: { command: "SECRET-1" } };
  const LEASE = { type: "lease", data: { owner: "ann", principal: "ann", screen: "SECRET-1" } };
  const TERM = { type: "term", data: { data: "SECRET-1", note: "SECRET-1" } };
  const NOTE = { type: "annotation", data: { deep: ["SECRET-1"] } };
  const events = [HOLD, LEASE, TERM, NOTE];

  it("are redacted where they hold what was shown, and where somebody writes about it", async () => {
    const seen = await redactEventsForRecipient(async () => RULES, events, recipient(false));
    expect(seen).toEqual([
      HOLD,
      LEASE,
      { type: "term", data: { data: "[hidden]", note: "SECRET-1" } },
      { type: "annotation", data: { deep: ["[hidden]"] } },
    ]);
    expect(seen[0]).toBe(HOLD);
  });

  it("are as they were without a policy, or rules of it", async () => {
    expect(await redactEventsForRecipient(undefined, events, recipient(false))).toBe(events);
    expect(await redactEventsForRecipient(async () => [], events, recipient(false))).toBe(events);
  });

  it("say nothing of the people to whoever only watches", async () => {
    expect(await redactEventsForRecipient(undefined, events, recipient(true))).toEqual([
      { type: "lease", data: { screen: "SECRET-1" } },
      TERM,
      NOTE,
    ]);
  });
});

it("a frame is as it was without rules", async () => {
  const frame = { type: "term", data: "SECRET-1" };
  const recipient = { workerId: "w1", ws: {}, role: "viewer" } as never;
  expect(await redactForRecipient(undefined, frame, recipient)).toBe(frame);
  expect(await redactForRecipient(async () => [], frame, recipient)).toBe(frame);
});
