//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The events of a worker, as somebody takes them. */

import { describe, expect, it } from "vitest";
import { known } from "../testing/socket-harness.ts";
import {
  type Awaited,
  compileWatchPattern,
  type EventFilter,
  EventSubscription,
  fitted,
  MAX_QUEUED_BYTES,
  MAX_QUEUED_EVENTS,
  MAX_WATCHERS_PER_WORKER,
} from "./event-subscription.ts";
import type { OutputPolicy } from "./output-policy.ts";
import { SessionHub } from "./session-hub.ts";

const READER = { principal: known("vera", ["viewer"]) };

/** A hub with one worker, and somebody who watches it. */
function watched(filter: EventFilter = {}, outputPolicy?: OutputPolicy) {
  const counted: string[] = [];
  const hub = new SessionHub({ outputPolicy, onMetric: (name) => counted.push(name) });
  hub.registerWorker("w", { sendText: async () => undefined }, "open");
  return { hub, counted, events: new EventSubscription(hub, "w", READER, filter) };
}

const typeOf = (next: Awaited) => (typeof next === "string" ? next : next.event.type);

describe("the next event", () => {
  it("is the oldest nobody has taken, and says whose it is", async () => {
    const { hub, events } = watched();
    await hub.appendEvent("w", "one", { k: 1 });
    await hub.appendEvent("w", "two");
    expect(await events.next(0)).toMatchObject({ event: { worker_id: "w", type: "one", seq: 1, data: { k: 1 } } });
    expect(typeOf(await events.next(0))).toBe("two");
    expect(await events.next(1)).toBe("timed out");
  });

  it("is waited for, and the wait ends with the worker or the reader", async () => {
    const { hub, events } = watched();
    const waiting = events.next(60_000);
    await hub.appendEvent("w", "late");
    expect(typeOf(await waiting)).toBe("late");
    const last = events.next(60_000);
    hub.events.closeWorker("w");
    expect(await last).toBe("ended");

    const { hub: next, events: staying } = watched({ everyWorker: true });
    next.events.closeWorker("w");
    await next.appendEvent("w", "after");
    expect(typeOf(await staying.next(0))).toBe("after");
    staying.close();
    expect(next.events.watcherCount("w")).toBe(0);

    const { hub: other, events: left } = watched();
    const nobody = left.next(60_000);
    left.close();
    expect(await nobody).toBe("ended");
    expect(other.events.watcherCount("w")).toBe(0);
  });

  it("is still had when the worker went after it", async () => {
    const { hub, events } = watched();
    await hub.appendEvent("w", "one");
    hub.events.closeWorker("w");
    expect(typeOf(await events.next(0))).toBe("one");
    expect(await events.next(60_000)).toBe("ended");
  });

  it("is of a type that was asked for", async () => {
    const { hub, events } = watched({ types: new Set(["two"]) });
    await hub.appendEvent("w", "one");
    await hub.appendEvent("w", "two");
    expect(typeOf(await events.next(0))).toBe("two");
  });

  it("has what was asked for on its screen, near the top of it", async () => {
    const { hub, events } = watched({ pattern: compileWatchPattern("^ready") });
    await hub.appendEvent("w", "term", { data: "ready" });
    await hub.commitSnapshotEvent("w", { screen: "not ready" });
    await hub.commitSnapshotEvent("w", { screen: `${"x".repeat(8192)}ready` });
    // Searched for from the start each time, whatever was found before.
    await hub.commitSnapshotEvent("w", { screen: "ready 1" });
    await hub.commitSnapshotEvent("w", { screen: "ready 2" });
    expect(await events.next(0)).toMatchObject({ event: { data: { screen: "ready 1" } } });
    expect(await events.next(0)).toMatchObject({ event: { data: { screen: "ready 2" } } });
    expect(await events.next(1)).toBe("timed out");
  });

  it("is looked for in what its reader is shown", async () => {
    const policy: OutputPolicy = async ({ role, workerId }) =>
      role === "viewer" && workerId === "w" ? [{ pattern: "SECRET", replacement: "[hidden]" }] : [];
    const { hub, events } = watched({ pattern: compileWatchPattern("SECRET") }, policy);
    await hub.commitSnapshotEvent("w", { screen: "a SECRET" });
    expect(await events.next(1)).toBe("timed out");
    const shown = new EventSubscription(hub, "w", READER, { pattern: compileWatchPattern("hidden") });
    await hub.commitSnapshotEvent("w", { screen: "a SECRET" });
    expect(await shown.next(0)).toMatchObject({ event: { data: { screen: "a [hidden]" } } });
  });
});

describe("a pattern that could be searched for for ever, or is none", () => {
  it.each(["(a+)+$", "(a|b|ab)*c", "(", "["])("is refused: %s", (pattern) => {
    expect(() => compileWatchPattern(pattern)).toThrow();
  });
});

describe("a reader that is slow", () => {
  it("misses the oldest, and is told how many", async () => {
    const { hub, counted, events } = watched();
    for (let at = 0; at < MAX_QUEUED_EVENTS + 2; at += 1) {
      await hub.appendEvent("w", "e");
    }
    expect(events.dropped).toBe(2);
    expect(counted).toEqual(["event_bus_subscriber_drop_total", "event_bus_subscriber_drop_total"]);
    expect(await events.next(0)).toMatchObject({ event: { seq: 3 } });
  });

  it("misses the oldest when the newer ones are long, whatever it has taken", async () => {
    const { hub, events } = watched();
    const half = "x".repeat(MAX_QUEUED_BYTES / 2 - 1000);
    for (let at = 0; at < 2; at += 1) {
      await hub.appendEvent("w", "e", { half });
    }
    expect(events.dropped).toBe(0);
    await events.next(0);
    await hub.appendEvent("w", "e", { half });
    expect(events.dropped).toBe(0);
    await hub.appendEvent("w", "e", { half });
    expect(events.dropped).toBe(1);
    expect(await events.next(0)).toMatchObject({ event: { seq: 3 } });
  });

  it("never gets one that cannot be made to fit", async () => {
    const { hub, events } = watched();
    await hub.appendEvent("w", "e", { list: ["x".repeat(MAX_QUEUED_BYTES)] });
    expect(events.dropped).toBe(1);
    expect(await events.next(1)).toBe("timed out");
  });

  it("is one of so many", () => {
    const { hub } = watched();
    for (let at = 1; at < MAX_WATCHERS_PER_WORKER; at += 1) {
      new EventSubscription(hub, "w", READER);
    }
    expect(() => new EventSubscription(hub, "w", READER)).toThrow("too many watchers of this session");
  });
});

describe("an event that is too long", () => {
  const bytes = (item: object) => new TextEncoder().encode(JSON.stringify(item)).length;

  it.each([
    ["term", { data: "0123456789" }, { data: "56789" }],
    ["snapshot", { screen: "0123456789", raw_tail: "abc" }, { screen: "56789", raw_tail: "" }],
    ["snapshot", { screen: "0123456789" }, { screen: "56789" }],
    ["analysis", { formatted: "0123456789" }, { formatted: "56789" }],
    // Three bytes each: what is left of one that does not fit goes with it.
    ["term", { data: "€€€€" }, { data: "€" }],
  ])("keeps the newest of a %s %j", (type, data, left) => {
    const limit = bytes({ type, data: { ...left } }) + (JSON.stringify(data).includes("€") ? 2 : 0);
    expect(fitted({ type, data }, limit)).toEqual({ item: { type, data: left }, bytes: bytes({ type, data: left }) });
  });

  it("stays as it is when it is not", () => {
    const item = { type: "term", data: { data: "ls" } };
    expect(fitted(item, bytes(item))).toEqual({ item, bytes: bytes(item) });
  });

  it("is none when not even its text gone would do", () => {
    expect(fitted({ type: "term", data: { data: "0123456789" } }, 10)).toBeUndefined();
  });
});
