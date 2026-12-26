//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Deployment, stubWorkerd, tokenFor } from "../testing/cf-session.ts";
import { MAX_EVENT_PAGE_CHARS, SSE_MAX_EVENTS } from "./index.ts";

const START = 1_800_000_000;

beforeEach(async () => {
  await stubWorkerd();
  vi.useFakeTimers({ now: START * 1000, toFake: ["Date", "performance"] });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** A session in which so much was printed. */
async function printed(...output: string[]): Promise<Deployment> {
  const app = new Deployment();
  const { store } = app;
  for (const data of output) {
    store.appendEvent("s1", "term", { type: "term", data });
  }
  return app;
}

async function ask(app: Deployment, path: string, headers: Record<string, string> = {}): Promise<Response> {
  return await app.ask(`/api/sessions/s1/${path}`, { token: await tokenFor("ann", ["viewer"]), headers });
}

/** An event that was printed. */
const event = (seq: number, data: string) => ({ seq, ts: START, type: "term", data: { type: "term", data } });

const many = (count: number): string[] => Array.from({ length: count }, (_, index) => String(index + 1));

describe("events", () => {
  it("are handed out from where the caller is", async () => {
    const app = await printed("a", "b", "c");
    const page = { session_id: "s1", latest_seq: 3, min_event_seq: 1 };
    expect(await (await ask(app, "events")).json()).toEqual({
      ...page,
      after_seq: 0,
      has_more: false,
      events: [event(1, "a"), event(2, "b"), event(3, "c")],
    });
    expect(await (await ask(app, "events?after_seq=1&limit=1")).json()).toEqual({
      ...page,
      after_seq: 1,
      has_more: true,
      events: [event(2, "b")],
    });
    expect(await (await ask(app, "events?after_seq=3")).json()).toMatchObject({ has_more: false, events: [] });
    // A full page may be the last one. That is found out by asking for the next.
    expect(await (await ask(app, "events?limit=3")).json()).toMatchObject({ has_more: true, events: [{}, {}, {}] });
  });

  it.each([
    ["", 100],
    ["?limit=x&after_seq=y", 100],
    ["?limit=0", 1],
    ["?limit=200", 200],
    ["?limit=9999", 500],
  ])("are handed out by the page: %s", async (query, length) => {
    const { events, after_seq } = (await (await ask(await printed(...many(501)), `events${query}`)).json()) as {
      events: unknown[];
      after_seq: number;
    };
    expect(events).toHaveLength(length);
    expect(after_seq).toBe(0);
  });

  it("are no more at once than the object has room for", async () => {
    const app = await printed("x".repeat(MAX_EVENT_PAGE_CHARS), "b", "c");
    expect(await (await ask(app, "events")).json()).toMatchObject({ has_more: true, events: [{ seq: 1 }] });
    expect(await (await ask(app, "events?after_seq=1")).json()).toMatchObject({ has_more: false, events: [{}, {}] });
  });
});

describe("a watch", () => {
  it("chooses events by what they are and what is in them", async () => {
    const app = await printed("an error", "all is well");
    app.store.appendEvent("s1", "snapshot", { type: "snapshot", screen: "an error" });
    const seqs = async (query: string): Promise<unknown> => {
      const said = (await (await ask(app, `events/watch${query}`)).json()) as { events: Array<{ seq: number }> };
      expect(said).toMatchObject({ dropped_count: 0, timed_out: false });
      return said.events.map(({ seq }) => seq);
    };
    expect(await seqs("")).toEqual([1, 2, 3]);
    expect(await seqs("?event_types=term,other,")).toEqual([1, 2]);
    expect(await seqs("?event_types=,&pattern=")).toEqual([1, 2, 3]);
    // It is looked for on the screen, which output is not.
    expect(await seqs("?pattern=err|well")).toEqual([3]);
    expect(await seqs("?pattern=err&event_types=term")).toEqual([]);
    expect(await seqs("?max_events=2")).toEqual([2, 3]);
    app.store.appendEvent("s1", "snapshot", { type: "snapshot", screen: `${"x".repeat(8191)}yz` });
    expect(await seqs("?pattern=y")).toEqual([4]);
    expect(await seqs("?pattern=z")).toEqual([]);
  });

  it("goes back as far as there are events", async () => {
    const app = await printed("first", ...many(120));
    const said = (await (await ask(app, "events/watch?max_events=1&event_types=term")).json()) as {
      events: unknown[];
    };
    expect(said.events).toEqual([event(121, many(120).at(-1) as string)]);
    app.store.appendEvent("s1", "other", {});
    for (const [index] of many(110).entries()) {
      app.store.appendEvent("s1", "more", { index });
    }
    const found = (await (await ask(app, "events/watch?event_types=other")).json()) as typeof said;
    expect(found.events).toMatchObject([{ seq: 122, type: "other" }]);
  });

  it("is no more at once than the object has room for", async () => {
    const app = await printed();
    const big = "x".repeat(MAX_EVENT_PAGE_CHARS / 2);
    for (let index = 0; index < 3; index += 1) {
      app.store.appendEvent("s1", "term", { data: big });
    }
    const seqs = async (): Promise<number[]> =>
      ((await (await ask(app, "events/watch")).json()) as { events: Array<{ seq: number }> }).events.map(
        ({ seq }) => seq,
      );
    expect(await seqs()).toEqual([3]);
    app.store.appendEvent("s1", "term", { data: `${big}${big}` });
    expect(await seqs()).toEqual([4]);
    const wrapped = JSON.stringify({ data: "" }).length;
    app.store.appendEvent("s1", "term", { data: "x" });
    app.store.appendEvent("s1", "term", { data: "x".repeat(MAX_EVENT_PAGE_CHARS - 2 * wrapped - 1) });
    expect(await seqs()).toEqual([5, 6]);
    app.store.appendEvent("s1", "term", { data: "xx" });
    expect(await seqs()).toEqual([7]);
  });

  it.each([
    ["", 50],
    ["?max_events=0", 1],
    ["?max_events=999", 200],
  ])("is of so many events: %s", async (query, length) => {
    const said = (await (await ask(await printed(...many(201)), `events/watch${query}`)).json()) as {
      events: unknown[];
    };
    expect(said.events).toHaveLength(length);
  });

  it.each([
    ["(", "not a valid regex"],
    ["(a+)+", "may take too long"],
    ["a".repeat(201), "longer than 200 characters"],
  ])("is not for %s", async (pattern, problem) => {
    const response = await ask(await printed("a"), `events/watch?pattern=${encodeURIComponent(pattern)}`);
    expect(response.status).toBe(422);
    expect(await response.json()).toEqual({ error: `invalid pattern: ${problem}` });
  });
});

describe("a stream", () => {
  it("is one batch, and says where the next begins", async () => {
    const app = await printed("a", "b");
    const response = await ask(app, "events/stream");
    expect(response.headers.get("Content-Type")).toBe("text/event-stream; charset=utf-8");
    const { ts } = event(1, "a");
    expect(await response.text()).toBe(
      [
        "id: 1",
        `data: {"seq": 1, "ts": ${ts}, "type": "term", "data": {"type": "term", "data": "a"}}`,
        "",
        "id: 2",
        `data: {"seq": 2, "ts": ${ts}, "type": "term", "data": {"type": "term", "data": "b"}}`,
        "",
        "retry: 3000",
        "",
      ].join("\n"),
    );
    expect(await (await ask(app, "events/stream", { "Last-Event-ID": "1" })).text()).toMatch(/^id: 2\n/);
    expect(await (await ask(app, "events/stream?after_seq=2")).text()).toBe("retry: 3000\n");
  });

  it("is bounded", async () => {
    const ids = async (app: Deployment): Promise<number> =>
      ((await (await ask(app, "events/stream")).text()).match(/^id: /gm) ?? []).length;
    expect(await ids(await printed(...many(SSE_MAX_EVENTS + 1)))).toBe(SSE_MAX_EVENTS);
    expect(await ids(await printed("x".repeat(MAX_EVENT_PAGE_CHARS), "b"))).toBe(1);
  });
});

describe("a recording", () => {
  it("is there once something happened", async () => {
    const meta = async (app: Deployment): Promise<unknown> => await (await ask(app, "recording")).json();
    const about = { session_id: "s1", enabled: true };
    expect(await meta(await printed())).toEqual({ ...about, entry_count: 0, exists: false });
    expect(await meta(await printed("a", "b"))).toEqual({ ...about, entry_count: 2, exists: true });
  });

  it("is read from the end, or from where the caller says", async () => {
    const app = await printed("a", "b", "c");
    app.store.appendEvent("s1", "annotation", { type: "annotation" });
    const read = async (query: string): Promise<unknown> => {
      const entries = (await (await ask(app, `recording/entries${query}`)).json()) as Array<{
        data: { data?: string };
      }>;
      return entries.map(({ data }) => data.data ?? data);
    };
    const note = { type: "annotation" };
    expect(await read("")).toEqual(["a", "b", "c", note]);
    expect(await read("?limit=2")).toEqual(["c", note]);
    expect(await read("?limit=2&offset=1")).toEqual(["b", "c"]);
    expect(await read("?limit=2&offset=-1")).toEqual(["a", "b"]);
    expect(await read("?limit=2&offset=x")).toEqual(["a", "b"]);
    expect(await read("?limit=2&offset=&event=")).toEqual(["c", note]);
    expect(await read("?event=annotation")).toEqual([note]);
    expect(await (await ask(app, "recording/entries?limit=1&offset=0")).json()).toEqual([
      { ts: START, event: "term", data: { type: "term", data: "a" } },
    ]);
  });

  it.each([
    ["", 200],
    ["?limit=0", 1],
    ["?limit=9999", 500],
  ])("is read by the page: %s", async (query, length) => {
    expect(await (await ask(await printed(...many(501)), `recording/entries${query}`)).json()).toHaveLength(length);
  });

  it("is no more at once than the object has room for", async () => {
    const app = await printed("a", "x".repeat(MAX_EVENT_PAGE_CHARS));
    expect(await (await ask(app, "recording/entries")).json()).toHaveLength(1);
  });

  it("is downloaded whole, a line for each entry", async () => {
    const app = await printed(...many(1200));
    const response = await ask(app, "recording/download");
    expect(response.headers.get("Content-Type")).toBe("application/x-ndjson");
    expect(response.headers.get("Content-Disposition")).toBe('attachment; filename="s1.jsonl"');
    const lines = (await response.text()).split("\n");
    expect(lines.pop()).toBe("");
    expect(lines.map((line) => JSON.parse(line).data.data)).toEqual(many(1200));
    expect(JSON.parse(lines[0] as string)).toEqual({ ts: START, event: "term", data: { type: "term", data: "1" } });
    expect(await (await ask(await printed(), "recording/download")).text()).toBe("");
  });

  it("ends where it was when it was asked for", async () => {
    const app = await printed("a");
    const response = await ask(app, "recording/download");
    app.store.appendEvent("s1", "term", { type: "term", data: "b" });
    expect((await response.text()).split("\n")).toHaveLength(2);
  });
});
