//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeContext, FakeRegistry } from "../testing/cf-durable-object.ts";
import { defaultConfig, randomId, SessionEntry, SessionState } from "./index.ts";

/** An hour of 2027, on a whole second. */
const START = 1_800_000_000;

const state = (ctx: FakeContext): SessionState => new SessionState(ctx, defaultConfig());

/** A registry's entry of `s1`, read. */
async function entryOf(said: Record<string, unknown> | undefined, broken = false): Promise<SessionEntry> {
  const kv = new FakeRegistry();
  kv.broken = broken;
  if (said !== undefined) {
    kv.entries.set("session:s1", JSON.stringify(said));
  }
  const entry = new SessionEntry(kv);
  await entry.refresh("s1");
  return entry;
}

beforeEach(() => vi.useFakeTimers({ now: START * 1000 }));
afterEach(() => vi.useRealTimers());

describe("whose session it is", () => {
  it.each(["ushell-ushell-123456abcdef", "ushell-123456abcdef0"])(
    "leaves the ad hoc shell %s open before the registry describes it",
    (id) => expect(state(new FakeContext(id)).inputMode).toBe("open"),
  );

  it("is what the object is called", () => {
    const subject = state(new FakeContext("s1"));
    expect(subject.workerId).toBe("s1");
    expect(subject.meta).toEqual({
      display_name: "s1",
      connector_type: "unknown",
      created_at: 0,
      tags: [],
      owner: null,
      tenant_id: null,
    });
    expect(subject.described).toBe(false);
    expect(subject).toMatchObject({ lifecycle: "stopped", inputMode: "hijack", deleted: false, activationSeq: 0 });
    expect(subject.snapshot).toBeUndefined();
    expect(subject.workerGeneration).toBeUndefined();
    expect(subject.hijack.session).toBeUndefined();
  });

  it("is read from the storage when the object has no name", () => {
    const ctx = new FakeContext();
    const first = state(ctx);
    expect(first.workerId).toBe("default");
    first.name("s1");
    first.activate();
    expect(state(ctx.evict()).workerId).toBe("s1");
    first.name("s2");
    expect(first.workerId).toBe("s1");
  });

  it("cannot be kept without SQLite", () => {
    const ctx = new FakeContext("s1");
    delete ctx.storage.sql;
    expect(() => state(ctx)).toThrow("Durable Object sqlite storage is required");
  });
});

describe("a runtime", () => {
  it("is counted once, and leaves nothing until then", () => {
    const ctx = new FakeContext("s1");
    const first = state(ctx);
    expect(ctx.rows("runtime_activations")).toBe(0);
    first.activate();
    first.activate();
    expect(first.activationSeq).toBe(1);
    const second = state(ctx.evict());
    second.activate();
    expect(second.activationSeq).toBe(2);
    expect(second.incarnation).not.toBe(first.incarnation);
    expect(second.store.loadRuntimeActivation("s1")?.incarnation).toBe(second.incarnation);
  });

  it("names what it makes so that nobody guesses it", () => {
    expect(randomId()).toMatch(/^[\w-]{24}$/);
    expect(randomId(32)).toMatch(/^[\w-]{43}$/);
    expect(randomId()).not.toBe(randomId());
  });
});

describe("what a session says about itself", () => {
  const SAID = {
    display_name: "one",
    connector_type: "shell",
    created_at: 5,
    tags: ["a"],
    visibility: "private",
    owner: "user-1",
    tenant_id: "acme",
  };

  it("is taken from the registry once, and kept", async () => {
    const ctx = new FakeContext("s1");
    const subject = state(ctx);
    subject.describe(await entryOf({ ...SAID, share_token_hash: "digest" }));
    expect(subject.meta).toEqual(SAID);
    subject.describe(await entryOf({ ...SAID, visibility: "public" }));
    expect(subject.meta).toEqual(SAID);
    // Not until somebody was let in.
    expect(ctx.rows("session_meta")).toBe(0);
    subject.activate();
    expect(state(ctx.evict()).meta).toEqual(SAID);
  });

  it("is filled in where the registry left it out", async () => {
    const subject = state(new FakeContext("s1"));
    subject.describe(await entryOf({ session_id: "s1", visibility: "operator" }));
    expect(subject.meta).toEqual({
      display_name: "s1",
      connector_type: "unknown",
      created_at: START,
      tags: [],
      visibility: "operator",
      owner: null,
      tenant_id: null,
    });
  });

  it("is nobody's until somebody said, and not put away", async () => {
    // The registry shows a new entry late. What is put away would stand for good.
    const ctx = new FakeContext("s1");
    const subject = state(ctx);
    for (const entry of [
      await entryOf(undefined),
      await entryOf(undefined, true),
      await entryOf({ owner: "mallory" }),
    ]) {
      subject.describe(entry);
      subject.activate();
      expect(subject.meta).toMatchObject({ display_name: "s1", owner: null });
      expect(subject.described).toBe(false);
      expect(ctx.rows("session_meta")).toBe(0);
    }
    subject.describe(await entryOf(SAID));
    expect(subject.meta).toEqual(SAID);
    subject.activate();
    expect(ctx.rows("session_meta")).toBe(1);
  });
});

describe("being woken", () => {
  it("sets an alarm when a tunnel first gets a deadline", async () => {
    const ctx = new FakeContext("s1");
    state(ctx).tunnelDue = START + 30;
    await ctx.settle();
    expect(ctx.alarmAt).toBe((START + 30) * 1000);
  });

  it("is at the earliest of the times asked for", async () => {
    const ctx = new FakeContext("s1");
    const subject = state(ctx);
    subject.wakeAt(START + 60.5);
    subject.wakeAt(START + 90);
    await ctx.settle();
    expect(ctx.alarmAt).toBe((START + 60) * 1000 + 500);
    subject.wakeAt(START + 30);
    subject.wakeAt(START + 40);
    await ctx.settle();
    expect(ctx.alarmAt).toBe((START + 30) * 1000);
    // Taken off when it goes, so that the next one can be later.
    ctx.alarmAt = undefined;
    subject.wakeAt(START + 90);
    await ctx.settle();
    expect(ctx.alarmAt).toBe((START + 90) * 1000);
  });
});

describe("what the next runtime finds", () => {
  it("is the mode, the screen and the worker", () => {
    const ctx = new FakeContext("s1");
    const subject = state(ctx);
    subject.inputMode = "open";
    subject.snapshot = { type: "snapshot", screen: "$ ", ts: 1 };
    subject.workerGeneration = "g1";
    expect(state(ctx.evict())).toMatchObject({
      inputMode: "open",
      snapshot: { type: "snapshot", screen: "$ ", ts: 1 },
      workerGeneration: "g1",
    });
    subject.inputMode = "hijack";
    subject.workerGeneration = undefined;
    const next = state(ctx.evict());
    expect(next.inputMode).toBe("hijack");
    expect(next.workerGeneration).toBeUndefined();
  });

  it("is the lease, for as long as it had left", async () => {
    const ctx = new FakeContext("s1");
    const subject = state(ctx);
    const { session } = subject.hijack.acquire("alice", 60);
    Object.assign(session as object, { acquiredBy: "user-1" });
    subject.persistLease(session as never);
    await ctx.settle();
    expect(ctx.alarmAt).toBe((START + 60) * 1000);

    vi.advanceTimersByTime(59_000);
    const next = state(ctx.evict());
    expect(next.hijack.session).toMatchObject({
      hijackId: session?.hijackId,
      owner: "alice",
      acquiredBy: "user-1",
    });
    vi.advanceTimersByTime(1_000);
    expect(next.hijack.session).toBeUndefined();
  });

  it("is a lease that ran out in between, so that it can be ended", () => {
    const ctx = new FakeContext("s1");
    const subject = state(ctx);
    subject.persistLease(subject.hijack.acquire("alice", 60).session as never);
    vi.advanceTimersByTime(3_600_000);
    const next = state(ctx.evict());
    expect(next.hijack.session).toBeUndefined();
    const expired = next.hijack.takeExpired();
    expect(expired?.owner).toBe("alice");
    expect(expired?.acquiredBy).toBeUndefined();
  });

  it("is no lease that is nobody's", () => {
    const ctx = new FakeContext("s1");
    const before = state(ctx);
    before.persistLease(before.hijack.acquire("alice", 60).session as never);
    ctx.db.exec("UPDATE session_state SET owner = NULL");
    expect(state(ctx.evict()).hijack.session).toBeUndefined();
  });

  it("is as many events as the deployment keeps", () => {
    const config = defaultConfig();
    config.limits.max_events_per_worker = 3;
    const { store } = new SessionState(new FakeContext("s1"), config);
    for (let seq = 1; seq <= 5; seq += 1) {
      store.appendEvent("s1", "term", {});
    }
    expect(store.listEventsSince("s1", 0).map(({ seq }) => seq)).toEqual([3, 4, 5]);
  });

  it("is no lease once it was given up", () => {
    const ctx = new FakeContext("s1");
    const subject = state(ctx);
    subject.persistLease(subject.hijack.acquire("alice", 60).session as never);
    subject.clearLease();
    expect(state(ctx.evict()).hijack.takeExpired()).toBeUndefined();
  });

  it("is that the session was deleted, and nothing else of it", () => {
    const ctx = new FakeContext("s1");
    const subject = state(ctx);
    subject.inputMode = "open";
    subject.store.appendEvent("s1", "term", { type: "term", data: "shown" });
    // As the Python Worker once left it.
    ctx.db.exec("UPDATE session_state SET deleted_at = 1");
    const next = state(ctx.evict());
    expect(next.deleted).toBe(true);
    expect(next.inputMode).toBe("hijack");
    expect(ctx.rows("session_events")).toBe(0);
    expect(next.store.loadSession("s1")?.deleted_at).toBe(1);
  });
});
