//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { describe, expect, it } from "vitest";
import { WorkerRegistry, WorkerTermState } from "../hub/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { EventLog, type EventWatcher, MAX_EVENT_DATA_CHARS, MAX_EVENT_KEYS_CHARS, typedKeys } from "./event-log.ts";

const { typed_events: TYPED } = loadGolden<{ typed_events: Array<{ keys: string; input_send: string }> }>(
  "security_identity_golden.json",
);

const SECRET = "password=hunter2"; // pragma: allowlist secret
const MASKED = "[PASSWORD_REDACTED]";

function log() {
  const registry = new WorkerRegistry<WorkerTermState>();
  const state = new WorkerTermState();
  registry.put("w", state);
  return { state, events: new EventLog(registry, () => 5) };
}

describe("what an event keeps of what was typed", () => {
  it.each(TYPED)("is redacted whole and then cut: $input_send", ({ keys, input_send }) => {
    expect(typedKeys(keys)).toBe(input_send);
  });

  it("is never half a character", () => {
    expect(typedKeys("\u{1f600}".repeat(MAX_EVENT_KEYS_CHARS + 1))).toBe("\u{1f600}".repeat(MAX_EVENT_KEYS_CHARS));
  });
});

describe("what an event keeps of what was shown", () => {
  it("is redacted before it is cut", () => {
    const { events, state } = log();
    const lead = " ".repeat(MAX_EVENT_DATA_CHARS - "password=hun".length);
    const event = events.append("w", "term", { data: `${lead}${SECRET} and more` });
    expect(event).toEqual({
      seq: 1,
      ts: 5,
      type: "term",
      data: { data: `${lead}${MASKED} and more`.slice(0, MAX_EVENT_DATA_CHARS) },
    });
    expect([...state.events]).toEqual([event]);
  });

  it("is kept as it is when it is no text", () => {
    expect(log().events.append("w", "term", { data: 42 }).data).toEqual({ data: 42 });
  });

  it("goes for an analysis and an annotation, and for nothing that shows no terminal", () => {
    const { events } = log();
    expect(events.append("w", "analysis", { formatted: SECRET }).data).toEqual({ formatted: MASKED });
    expect(events.append("w", "annotation", { label: SECRET, api_key: "k" }).data).toEqual({
      label: MASKED,
      api_key: "[SECRET_REDACTED]",
    });
    expect(events.append("w", "hijack_step", { note: SECRET }).data).toEqual({ note: SECRET });
  });

  it("is a copy of what came in", () => {
    const { events } = log();
    const data = { nested: { a: 1 } };
    const event = events.append("w", "x", data);
    data.nested.a = 2;
    expect(event.data).toEqual({ nested: { a: 1 } });
  });

  it("is given back redacted but not stored for a worker that has gone", () => {
    expect(log().events.append("gone", "term", { data: SECRET })).toEqual({
      seq: 0,
      ts: 5,
      type: "term",
      data: { data: MASKED },
    });
  });
});

describe("watching", () => {
  function watcher() {
    const seen: unknown[] = [];
    const it: EventWatcher = {
      onEvent: ({ seq, type }) => void seen.push([seq, type]),
      onClosed: () => void seen.push("closed"),
    };
    return { seen, it };
  }

  it("tells of a worker's events and screens until it is stopped", () => {
    const { events } = log();
    const one = watcher();
    const two = watcher();
    const stopOne = events.watch("w", one.it);
    const stopTwo = events.watch("w", two.it);
    events.append("w", "a");
    events.append("other", "b");
    stopOne();
    events.commitSnapshot("w", { screen: "" });
    expect(one.seen).toEqual([[1, "a"]]);
    expect(two.seen).toEqual([
      [1, "a"],
      [2, "snapshot"],
    ]);
    expect(events.watcherCount("w")).toBe(1);
    stopTwo();
    expect(events.watcherCount("w")).toBe(0);
  });

  it("ends when the worker is taken away, and leaves who comes after alone", () => {
    const { events } = log();
    const before = watcher();
    const after = watcher();
    const stop = events.watch("w", before.it);
    events.closeWorker("w");
    events.closeWorker("w");
    events.watch("w", after.it);
    stop();
    events.append("w", "a");
    expect(before.seen).toEqual(["closed"]);
    expect(after.seen).toEqual([[1, "a"]]);
  });
});
