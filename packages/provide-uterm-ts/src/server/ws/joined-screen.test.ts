//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Whoever joins is shown the present screen, and nobody else notices. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SCREEN_QUESTION_LOST_S } from "../../bridge/contracts.ts";
import { isForThoseWhoWait } from "../../hub/index.ts";
import { loadGolden } from "../../testing/golden.ts";
import { type FakeSocket, joinBrowser, joinWorker, WORKER_TOKEN } from "../../testing/socket-harness.ts";
import { SessionHub } from "../session-hub.ts";

/** A step, and what comes of it. The head of the generator says what each part is. */
interface Step {
  joins?: string;
  hijacks?: string;
  leaves?: string;
  output?: string;
  screen?: string;
  answers?: number | string;
  worker_again?: boolean;
  seconds?: number;
  asked: number;
  shown: Record<string, [string, string][]>;
  last: string;
  events: number;
}

const GOLDEN = loadGolden<{ first: string; lost_after_s: number; scenarios: { name: string; steps: Step[] }[] }>(
  "joinedscreen_golden.json",
);
const ID = "w1";

let now: number;
let hub: SessionHub;
let worker: FakeSocket;
let browsers: Map<string, FakeSocket>;

const state = () => hub.registry.require(ID);
/** The ids of the questions that the worker was asked for somebody since it was last looked at. */
const questions = () =>
  worker
    .news()
    .map((frame) => frame.req_id)
    .filter(isForThoseWhoWait) as string[];

beforeEach(async () => {
  now = 1000;
  browsers = new Map();
  hub = new SessionHub({ workerToken: WORKER_TOKEN, now: () => now, wallNow: () => 1 });
  worker = await joinWorker(hub);
  await worker.say({ type: "snapshot", screen: GOLDEN.first });
  worker.news();
});

afterEach(async () => {
  for (const socket of [...browsers.values(), worker]) {
    await socket.leave();
  }
});

describe("the screen of whoever joins", () => {
  it("is asked for again after as long as in the reference", () => {
    expect(SCREEN_QUESTION_LOST_S).toBe(GOLDEN.lost_after_s);
  });

  async function take(step: Step, asked: string[]): Promise<void> {
    const of = (name: string) => browsers.get(name) as FakeSocket;
    if (step.joins !== undefined) {
      browsers.set(step.joins, await joinBrowser(hub));
    } else if (step.hijacks !== undefined) {
      await of(step.hijacks).say({ type: "hijack_request" });
    } else if (step.leaves !== undefined) {
      await of(step.leaves).leave();
      browsers.delete(step.leaves);
    } else if (step.output !== undefined) {
      await worker.type(step.output);
    } else if (step.screen !== undefined) {
      const named = typeof step.answers === "number" ? asked[step.answers] : step.answers;
      await worker.say({ type: "snapshot", screen: step.screen, ...(named === undefined ? {} : { req_id: named }) });
    } else if (step.worker_again) {
      worker = await joinWorker(hub);
    } else {
      now += step.seconds as number;
    }
  }

  it.each(GOLDEN.scenarios)("is as in the reference: $name", async ({ steps }) => {
    const asked: string[] = [];
    for (const step of steps) {
      await take(step, asked);
      const fresh = questions();
      asked.push(...fresh);
      expect(new Set(asked).size).toBe(asked.length);
      const shown = [...browsers].map(([name, socket]) => {
        const news = socket.news();
        expect(news.filter((frame) => "req_id" in frame)).toEqual([]);
        const seen = news.flatMap(({ type, screen, data }) =>
          type === "snapshot" ? [[type, screen]] : type === "data" ? [["term", data]] : [],
        );
        return [name, seen] as const;
      });
      const { last, events } = step;
      expect({
        asked: fresh.length,
        shown: Object.fromEntries(shown.filter(([, seen]) => seen.length > 0)),
        last: state().lastSnapshot?.screen,
        events: state()
          .events.toArray()
          .filter(({ type }) => type === "term" || type === "snapshot").length,
      }).toEqual({ asked: step.asked, shown: step.shown, last, events });
    }
  });

  it("is held for a browser that is still being greeted", async () => {
    const here = await joinBrowser(hub);
    browsers.set("here", here);
    const [question] = questions();
    here.news();
    let greeted = () => {};
    const greeting = new Promise<void>((resolve) => {
      greeted = resolve;
    });
    hub.browserJoinHooks.push(({ peer }) => {
      state().awaitingScreen.add(peer);
      return greeting;
    });
    const late = await joinBrowser(hub);
    browsers.set("late", late);
    await worker.type("x");
    await worker.say({ type: "snapshot", screen: "with x", req_id: question });
    expect(late.of("snapshot")).toEqual([]);
    greeted();
    await worker.type("y");
    expect(late.news().slice(2)).toEqual([
      expect.objectContaining({ type: "snapshot", screen: GOLDEN.first }),
      expect.objectContaining({ type: "snapshot", screen: "with x" }),
      { type: "data", data: "y" },
    ]);
  });

  it("is not kept for who left before the worker answered", async () => {
    await (await joinBrowser(hub)).leave();
    browsers.set("here", await joinBrowser(hub));
    expect([...state().awaitingScreen]).toEqual([...state().browsers.keys()]);
  });

  it("is asked of nobody who does not answer", async () => {
    const browser = await joinBrowser(hub);
    browsers.set("here", browser);
    questions();
    now += SCREEN_QUESTION_LOST_S;
    // Somebody who is no browser of the session, and one of a session that there is not.
    await hub.presence.requestScreenFor(ID, {} as never);
    await hub.presence.requestScreenFor("other", {} as never);
    expect(questions()).toEqual([]);
    expect([...state().awaitingScreen]).toHaveLength(1);
    await worker.leave();
    const [peer] = state().browsers.keys();
    await hub.presence.requestScreenFor(ID, peer as never);
    expect(worker.news()).toEqual([]);
  });

  it("is not taken from a worker that another has replaced", async () => {
    const browser = await joinBrowser(hub);
    browsers.set("here", browser);
    browser.news();
    const answer = { type: "snapshot", screen: "late" };
    await hub.showThoseWhoWait(ID, answer, {} as never);
    await hub.showThoseWhoWait("other", answer, {} as never);
    expect(browser.news()).toEqual([]);
    expect(state().awaitingScreen.size).toBe(1);
  });
});

const timeout = loadGolden<{
  seconds: number;
  warning: Record<string, unknown>;
  cases: { mode: "keep" | "retry" | "warn"; asked: number; warned: boolean }[];
}>("joinscreentimeout_golden.json");

describe("joining while the worker is silent", () => {
  afterEach(() => vi.useRealTimers());

  async function begin(mode: "keep" | "retry" | "warn") {
    await worker.leave();
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    hub = new SessionHub({ workerToken: WORKER_TOKEN, joinScreenTimeout: mode, now: () => now });
    worker = await joinWorker(hub);
    const waiting = await joinBrowser(hub);
    browsers.set("waiting", waiting);
    waiting.news();
    return waiting;
  }

  it("ignores a timer after its registry entry is removed", async () => {
    const waiting = await begin("warn");
    hub.registry.discard(ID);
    await vi.advanceTimersByTimeAsync(timeout.seconds * 1000);
    expect(waiting.news().some((f) => f.type === "error")).toBe(false);
  });

  it.each(timeout.cases)("has one shared $mode timeout", async ({ mode, asked, warned }) => {
    const waiting = await begin(mode);
    const gone = await joinBrowser(hub);
    await gone.leave();
    const first = questions();
    expect(first).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(timeout.seconds * 1000);
    const fresh = questions();
    expect(fresh).toHaveLength(asked);
    expect(fresh).not.toContain(first[0]);
    expect(waiting.news().filter((f) => f.type === "error")).toEqual(warned ? [timeout.warning] : []);
    await vi.advanceTimersByTimeAsync(timeout.seconds * 2000);
    expect(questions()).toEqual([]);
    expect(waiting.news()).toEqual([]);
    await worker.say({ type: "snapshot", screen: "late", req_id: first[0] });
    expect(waiting.news().some((f) => f.screen === "late")).toBe(true);
  });

  it.each(["leave", "replace", "answer", "broadcast", "disconnect"])("cancels on %s", async (stop) => {
    const waiting = await begin("warn");
    if (stop === "leave") {
      await waiting.leave();
      browsers.clear();
    } else if (stop === "replace") worker = await joinWorker(hub);
    else if (stop === "disconnect") await worker.leave();
    else
      await worker.say({ type: "snapshot", screen: "reply", ...(stop === "answer" ? { req_id: questions()[0] } : {}) });
    expect(state().screenTimer).toBeUndefined();
    await vi.advanceTimersByTimeAsync(timeout.seconds * 1000);
    expect(waiting.news().some((f) => f.type === "error")).toBe(false);
  });
});
