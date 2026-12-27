//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who is in a session, as its browsers are told, and who of them drives. */

import { afterEach, describe, expect, it, vi } from "vitest";
import { loadGolden, must } from "../testing/golden.ts";
import { NOW, serve } from "../testing/served.ts";
import { type FakeSocket, joinBrowser, joinWorker, known, settled } from "../testing/socket-harness.ts";
import type { BootstrapOptions } from "./bootstrap.ts";
import type { BrowserSession } from "./ws/browser-messages.ts";
import type { BrowserPeer } from "./ws/browser-peer.ts";

type Frame = Record<string, unknown>;

const ALICE = known("alice", ["admin"]);
const BOB = known("bob", ["viewer"]);
const sockets: FakeSocket[] = [];

afterEach(async () => {
  await Promise.all(sockets.splice(0).map((socket) => socket.leave()));
});

function build(options: BootstrapOptions = {}) {
  const { hub } = serve([{ session_id: "w1", presence: true }], {}, options);
  const join = async (principal = ALICE, workerId = "w1") => {
    const socket = await joinBrowser(hub, { principal, workerId });
    sockets.push(socket);
    return socket;
  };
  return { hub, join };
}

/** Who is there, by the last roster `socket` was sent. */
const roster = (socket: FakeSocket): unknown[] =>
  must(socket.of("presence_sync").at(-1)?.users as Frame[] | undefined, "a roster").map(({ user_id }) => user_id);

/** What `socket` was told since it was last asked, of these kinds. */
const told = (socket: FakeSocket, ...types: string[]) =>
  socket.news().filter(({ type }) => types.includes(type as string));

describe("a browser that joins", () => {
  it("is told who is there before it is shown the screen, and the others are told of it", async () => {
    const { hub, join } = build();
    const alice = await join();
    expect(alice.received.map(({ type }) => type)).toEqual(["hello", "hijack_state", "presence_sync"]);
    expect(alice.received[0]).toMatchObject({ presence_enabled: true });
    expect(alice.received[2]).toMatchObject({
      config: { auto_transfer_idle_s: 30, keystroke_queue: "display" },
      users: [{ user_id: "/alice", name: "alice", role: "admin", is_owner: false }],
    });
    const bob = await join(BOB);
    expect(roster(bob)).toEqual(["/alice", "/bob"]);
    expect(roster(alice)).toEqual(["/alice", "/bob"]);
    expect(hub.registry.get("w1")?.browsers.size).toBe(2);
  });

  it("finds everybody who is there, however long they only watched", async () => {
    let seconds = NOW;
    const { join } = build({ now: () => seconds });
    const alice = await join();
    seconds += 3600;
    expect(roster(await join(BOB))).toEqual(["/alice", "/bob"]);
    alice.news();
    await alice.say({ type: "presence_update", typing: true });
    expect(told(alice, "presence_update")).toMatchObject([{ user_id: "/alice", typing: true }]);
  });

  it("is told of its own session only", async () => {
    const { join } = build();
    const [alice, bob] = [await join(), await join(BOB, "w2")];
    expect([roster(alice), roster(bob)]).toEqual([["/alice"], ["/bob"]]);
  });

  it("is a person of its own in every tab of a test server, where everybody is the same admin", async () => {
    const { join } = build({ testMode: true });
    const [first, second] = [await join(), await join()];
    expect(new Set(roster(second)).size).toBe(2);
    second.news();
    await first.leave();
    expect(told(second, "presence_leave")).toHaveLength(1);
  });
});

describe("a browser that leaves", () => {
  it("is taken off everybody's list", async () => {
    const { join } = build();
    const [alice, bob] = [await join(), await join(BOB)];
    alice.news();
    await bob.leave();
    expect(told(alice, "presence_leave")).toEqual([{ type: "presence_leave", user_id: "/bob" }]);
    expect(roster(await join(known("carol", ["viewer"])))).toEqual(["/alice", "/carol"]);
  });

  it("is still there while another of its tabs is", async () => {
    const { join } = build();
    const [alice, tab, other] = [await join(), await join(BOB), await join(BOB)];
    alice.news();
    await tab.leave();
    expect(told(alice, "presence_leave")).toEqual([]);
    await other.say({ type: "presence_update", typing: true });
    expect(told(alice, "presence_update")).toMatchObject([{ user_id: "/bob", typing: true }]);
    await other.leave();
    expect(told(alice, "presence_leave")).toHaveLength(1);
  });

  it("leaves nothing behind when it was the last", async () => {
    const { join } = build();
    const alice = await join();
    await alice.say({ type: "control_request" });
    await alice.leave();
    // Whoever comes next finds nobody in control.
    expect((await join()).of("presence_sync").at(-1)).toMatchObject({ users: [{ is_owner: false }] });
  });

  it("is nobody's business in a session that has been put away meanwhile", async () => {
    const { hub, join } = build();
    const alice = await join();
    alice.news();
    const peer = [...must(hub.registry.get("w1"), "the session").browsers.keys()][0] as BrowserPeer;
    for (const hook of hub.browserLeaveHooks) {
      await hook({ workerId: "gone", peer } as BrowserSession);
    }
    expect(alice.news()).toEqual([]);
    expect(roster(await join(BOB))).toEqual(["/alice", "/bob"]);
  });
});

describe("what browsers say of themselves", () => {
  it("reaches the others, and what cannot be used reaches nobody", async () => {
    const { join } = build();
    const [alice, bob] = [await join(), await join(BOB)];
    for (const socket of [alice, bob]) {
      socket.news();
    }
    await bob.say({ type: "presence_update", scroll_line: 7, unheard_of: 1 });
    expect(told(alice, "presence_update")).toMatchObject([{ user_id: "/bob", scroll_line: 7 }]);
    await bob.say({ type: "presence_update", scroll_range: 7 });
    expect(told(alice, "presence_update")).toEqual([]);
    await bob.say({ type: "queued_input", keys: "ls\r" });
    expect(told(alice, "presence_update")).toEqual([]);
    await bob.say({ type: "queued_input", keys: ["ls"] });
    expect(alice.news()).toEqual([]);
    expect(bob.closed).toBeUndefined();
  });

  it("goes no further than to the people", async () => {
    const { hub, join } = build();
    const others: unknown[] = [];
    hub.browserMessageHooks.push(async (_session, { type }) => {
      others.push(type);
      return true;
    });
    const alice = await join();
    await alice.say({ type: "queued_input", keys: "ls" });
    await alice.say({ type: "something_else" });
    expect(others).toEqual(["something_else"]);
  });

  it("hands control over when nobody has it, and back when its owner asks again", async () => {
    const { join } = build();
    const [alice, bob] = [await join(), await join(known("bob", ["admin"]))];
    await bob.say({ type: "queued_input", keys: "ls" });
    alice.news();
    await bob.say({ type: "control_request" });
    expect(told(alice, "control_transfer")).toEqual([
      { type: "control_transfer", from_user_id: "", to_user_id: "/bob", reason: "handover", queued_keys: "" },
    ]);
    // Somebody else has it.
    await alice.say({ type: "control_request" });
    expect(told(alice, "control_transfer")).toEqual([]);
    await bob.say({ type: "control_request" });
    await settled();
    expect(told(alice, "control_transfer")).toMatchObject([{ from_user_id: "/bob", to_user_id: "" }]);
  });
});

const hosted = loadGolden<{
  cases: { queue: string; keys: string; display: string; transfer: string; public: string }[];
  idle_s: number;
  warn_s: number;
}>("deckmux_hosted_golden.json");

it("requires configured sessions to opt in", async () => {
  const { hub } = serve([{ session_id: "w1" }]);
  const browser = await joinBrowser(hub, { principal: ALICE });
  sockets.push(browser);
  expect(browser.of("hello")[0]?.presence_enabled).toBeFalsy();
  expect(browser.of("presence_sync")).toEqual([]);
  await browser.say({ type: "control_request" });
  expect(browser.of("control_transfer")).toEqual([]);
});

it.each(hosted.cases)("keeps a $queue queue on the requesting tab", async (record) => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  try {
    const { hub } = serve([{ session_id: "w1", presence: true, keystroke_queue: record.queue }]);
    const owner = await joinBrowser(hub, { principal: ALICE });
    const sender = await joinBrowser(hub, { principal: known("carol", ["admin"]) });
    const other = await joinBrowser(hub, { principal: known("carol", ["admin"]) });
    sockets.push(owner, sender, other);
    await owner.say({ type: "control_request" });
    await sender.say({ type: "queued_input", keys: record.keys });
    expect(sender.of("presence_update").at(-1)?.queued_keys).toBe(record.display);
    expect(other.of("presence_update")).toEqual([]);
    await vi.advanceTimersByTimeAsync((hosted.idle_s - hosted.warn_s) * 1000);
    expect(owner.of("auto_transfer_warning")).toMatchObject([{ seconds_remaining: hosted.warn_s }]);
    expect(sender.of("auto_transfer_warning")).toEqual([]);
    await owner.say({ type: "presence_update", typing: true });
    await vi.advanceTimersByTimeAsync(hosted.warn_s * 1000);
    expect(sender.of("control_transfer")).toHaveLength(1);
    await vi.advanceTimersByTimeAsync((hosted.idle_s - hosted.warn_s) * 1000);
    expect(sender.of("control_transfer").at(-1)).toMatchObject({ queued_keys: record.transfer, reason: "auto_idle" });
    expect(other.of("control_transfer").at(-1)?.queued_keys).toBe(record.public);
  } finally {
    vi.useRealTimers();
  }
});

it.each([0, 15, 200000])("honors idle limit %s and drops ineligible waiters", async (limit) => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  try {
    const { hub } = serve([{ session_id: "w1", presence: true, auto_transfer_idle_s: limit }]);
    const owner = await joinBrowser(hub, { principal: ALICE });
    const sender = await joinBrowser(hub, { role: "operator", principal: known("carol", ["operator"]) });
    sockets.push(owner, sender);
    const state = hub.registry.require("w1");
    state.inputMode = "open";
    await owner.say({ type: "control_request" });
    await owner.type("a");
    await owner.say({ type: "queued_input", keys: "x" });
    await sender.say({ type: "queued_input", keys: 123 });
    await sender.say({ type: "queued_input", keys: "" });
    await sender.say({ type: "queued_input", keys: "a" });
    await sender.say({ type: "queued_input", keys: "b" });
    if (limit === 15) state.inputMode = "hijack";
    await vi.advanceTimersByTimeAsync(limit === 200000 ? 86400000 : 30000);
    expect(owner.of("control_transfer")).toHaveLength(1);
    expect(sender.of("presence_update").at(-1)?.queued_keys).toBe("ab");
    hub.resetTurn?.("w1");
    await sender.say({ type: "control_request" });
    expect(sender.of("control_transfer").at(-1)?.queued_keys).toBe("");
  } finally {
    vi.useRealTimers();
  }
});

it("retires a wait when the owner leaves", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  try {
    const { join } = build();
    const owner = await join(),
      waiter = await join(known("bruce", ["admin"]));
    await owner.say({ type: "control_request" });
    await waiter.say({ type: "control_request" });
    await owner.leave();
    await vi.advanceTimersByTimeAsync(30000);
    expect(waiter.of("control_transfer")).toHaveLength(1);
  } finally {
    vi.useRealTimers();
  }
});

it("delivers keys to a lone sender, never to the next requester", async () => {
  const { join } = build();
  const first = await join();
  await first.say({ type: "queued_input", keys: "one" });
  await first.say({ type: "control_request" });
  expect(first.of("control_transfer").at(-1)?.queued_keys).toBe("one");
  const second = await join(known("bob", ["admin"]));
  const third = await join(known("carol", ["admin"]));
  for (const peer of [second, third]) await peer.say({ type: "queued_input", keys: "later" });
  await first.say({ type: "control_request" });
  await second.say({ type: "control_request" });
  expect(third.of("control_transfer").at(-1)?.queued_keys).toBe("");
});

it("announces the configured turn policy and honors disabling presence while connected", async () => {
  const policy = { keystroke_queue: "replay", auto_transfer_idle_s: 18, keystroke_replay_confirm: false };
  const { hub, registry } = serve([{ session_id: "w1", presence: true, ...policy }]);
  const owner = await joinBrowser(hub);
  sockets.push(owner);
  expect(owner.of("presence_sync")[0]?.config).toEqual(policy);
  registry.replace({ ...must(registry.definition("w1"), "a definition"), presence: false });
  await owner.say({ type: "control_request" });
  expect(owner.of("control_transfer")).toEqual([]);
});

it("allows ordinary input even when there is no presence to notify", async () => {
  const { hub } = serve([{ session_id: "w1" }]);
  const socket = await joinBrowser(hub);
  sockets.push(socket);
  await socket.type("a");
  await socket.say({ type: "ping" });
  expect(socket.of("pong")).toHaveLength(1);
});

it("resets idle time for owner input, but not a ping or a typing stop", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  try {
    const { join } = build();
    const owner = await join();
    const waiter = await join(known("carol", ["admin"]));
    await owner.say({ type: "control_request" });
    await waiter.say({ type: "control_request" });
    await vi.advanceTimersByTimeAsync(15000);
    await owner.type("x");
    await vi.advanceTimersByTimeAsync(15000);
    expect(owner.of("control_transfer")).toHaveLength(1);
    await owner.say({ type: "presence_update", typing: false });
    await owner.say({ type: "ping" });
    await vi.advanceTimersByTimeAsync(15000);
    expect(owner.of("control_transfer").at(-1)).toMatchObject({ reason: "auto_idle", to_user_id: "/carol" });
  } finally {
    vi.useRealTimers();
  }
});

it("accepts a fresh worker before the first browser has a turn", async () => {
  const { hub, join } = build();
  const worker = await joinWorker(hub);
  sockets.push(worker);
  const browser = await join();
  expect(browser.of("hello")[0]?.worker_online).toBe(true);
  expect(browser.of("presence_sync")[0]?.users).toMatchObject([{ user_id: "/alice", is_owner: false }]);
});

it("clears ownership and queued input on a worker reset", async () => {
  const { hub, join } = build();
  const owner = await join();
  const waiter = await join(known("carol", ["admin"]));
  await owner.say({ type: "control_request" });
  await waiter.say({ type: "queued_input", keys: "ls" });
  hub.resetTurn?.("w1");
  await waiter.say({ type: "control_request" });
  expect(waiter.of("control_transfer").at(-1)).toMatchObject({
    from_user_id: "",
    to_user_id: "/carol",
    queued_keys: "",
  });
});

it("cancels the last wait as soon as that browser leaves", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
  try {
    const { join } = build();
    const owner = await join();
    const waiter = await join(known("carol", ["admin"]));
    await owner.say({ type: "control_request" });
    const before = vi.getTimerCount();
    await waiter.say({ type: "control_request" });
    expect(vi.getTimerCount()).toBe(before + 1);
    await waiter.leave();
    expect(vi.getTimerCount()).toBe(before);
  } finally {
    vi.useRealTimers();
  }
});

it("starts a fresh turn under the new policy after the last browser leaves", async () => {
  const { hub, registry } = serve([{ session_id: "w1", presence: true }]);
  const old = await joinBrowser(hub);
  await old.leave();
  registry.replace({ ...must(registry.definition("w1"), "a definition"), keystroke_queue: "replay" });
  const next = await joinBrowser(hub);
  sockets.push(next);
  await next.say({ type: "queued_input", keys: "ls\r" });
  await next.say({ type: "control_request" });
  expect(next.of("control_transfer").at(-1)?.queued_keys).toBe("ls\r");
});

it("keeps the remaining sender's queue private when the owner leaves", async () => {
  const { join } = build();
  const owner = await join();
  const sender = await join(known("carol", ["admin"]));
  const viewer = await join(BOB);
  await owner.say({ type: "control_request" });
  await sender.say({ type: "queued_input", keys: "ls" });
  await owner.leave();
  await sender.say({ type: "control_request" });
  expect(sender.of("control_transfer").at(-1)).toMatchObject({
    from_user_id: "",
    to_user_id: "/carol",
    queued_keys: "ls",
  });
  expect(viewer.of("control_transfer").at(-1)?.queued_keys).toBe("");
});
