//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who is in a session, as its browsers are told, and who of them drives. */

import { afterEach, describe, expect, it } from "vitest";
import { must } from "../testing/golden.ts";
import { NOW, serve } from "../testing/served.ts";
import { type FakeSocket, joinBrowser, known, settled } from "../testing/socket-harness.ts";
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
  const { hub } = serve([{ session_id: "w1" }], {}, options);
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
    expect(told(alice, "presence_update")).toMatchObject([{ user_id: "/bob", queued_keys: "ls↵" }]);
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
    const [alice, bob] = [await join(), await join(BOB)];
    await bob.say({ type: "queued_input", keys: "ls" });
    alice.news();
    await bob.say({ type: "control_request" });
    expect(told(alice, "control_transfer")).toEqual([
      { type: "control_transfer", from_user_id: "", to_user_id: "/bob", reason: "handover", queued_keys: "ls" },
    ]);
    // Somebody else has it.
    await alice.say({ type: "control_request" });
    expect(told(alice, "control_transfer")).toEqual([]);
    await bob.say({ type: "control_request" });
    await settled();
    expect(told(alice, "control_transfer")).toMatchObject([{ from_user_id: "/bob", to_user_id: "" }]);
  });
});
