//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Whoever joins a session at the edge is shown the present screen, and nobody
 * else notices. The corpus is what the hosted server does; its generator says
 * what each part is.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FakeSocket } from "../testing/cf-durable-object.ts";
import { Deployment, stubWorkerd, WORKER_TOKEN } from "../testing/cf-session.ts";
import { loadGolden } from "../testing/golden.ts";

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

const GOLDEN = loadGolden<{ first: string; scenarios: { name: string; steps: Step[] }[] }>("joinedscreen_golden.json");

beforeEach(async () => {
  await stubWorkerd();
  vi.useFakeTimers({ now: 1_800_000_000_000, toFake: ["Date", "performance"] });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** A session, its worker, and its browsers by name. */
class Watched {
  readonly app = new Deployment();
  readonly browsers = new Map<string, FakeSocket>();
  readonly questions: string[] = [];
  worker!: FakeSocket;

  static async begin(): Promise<Watched> {
    const session = new Watched();
    session.worker = await session.app.worker();
    const forAll = session.worker.take().filter(({ type }) => type === "snapshot_req");
    expect(forAll).toEqual([expect.objectContaining({ req_id: expect.not.stringMatching(/^join:/) })]);
    await session.show(GOLDEN.first, String(forAll[0]?.req_id));
    return session;
  }

  async show(screen: string, answers?: string): Promise<void> {
    await this.app.say(this.worker, {
      type: "snapshot",
      screen,
      ...(answers === undefined ? {} : { req_id: answers }),
    });
  }

  async take(step: Step): Promise<void> {
    const of = (name: string) => this.browsers.get(name) as FakeSocket;
    if (step.joins !== undefined) {
      this.browsers.set(step.joins, await this.app.arrivingBrowser("admin", step.joins));
    } else if (step.hijacks !== undefined) {
      await this.app.say(of(step.hijacks), { type: "hijack_request" });
    } else if (step.leaves !== undefined) {
      await this.app.hangUp(of(step.leaves));
      this.browsers.delete(step.leaves);
    } else if (step.output !== undefined) {
      await this.app.say(this.worker, step.output);
    } else if (step.screen !== undefined) {
      await this.show(step.screen, typeof step.answers === "number" ? this.questions[step.answers] : step.answers);
    } else if (step.worker_again) {
      this.worker = await this.app.worker();
    } else {
      vi.advanceTimersByTime((step.seconds as number) * 1000);
    }
  }

  /** How often the worker was asked for somebody since the last look. */
  asked(): number {
    const fresh = this.worker
      .take()
      .filter(({ type, req_id }) => type === "snapshot_req" && String(req_id).startsWith("join:"))
      .map(({ req_id }) => String(req_id));
    this.questions.push(...fresh);
    expect(new Set(this.questions).size).toBe(this.questions.length);
    return fresh.length;
  }

  /** What the browsers were shown since the last look. */
  shown(): Record<string, unknown[]> {
    const shown = [...this.browsers].map(([name, browser]) => {
      const frames = browser.take();
      expect(frames.filter((frame) => "req_id" in frame)).toEqual([]);
      const seen = frames.filter(({ type }) => type === "snapshot" || type === "term");
      return [name, seen.map(({ type, screen, data }) => [type, type === "term" ? data : screen])] as const;
    });
    return Object.fromEntries(shown.filter(([, seen]) => seen.length > 0));
  }

  /** The snapshot that is stored. */
  screen(): Record<string, unknown> {
    return this.app.store.loadSession("s1")?.last_snapshot as Record<string, unknown>;
  }

  /** What is stored: the screen, and how much was made an event. */
  stored() {
    const { store } = this.app;
    const events = store.listEventsSince("s1", 0).filter(({ type }) => type === "term" || type === "snapshot");
    return { last: this.screen().screen, events: events.length };
  }
}

const screens = (browser: FakeSocket) =>
  browser
    .take()
    .filter(({ type }) => type === "snapshot")
    .map(({ screen }) => screen);

describe("the screen of whoever joins at the edge", () => {
  it.each(GOLDEN.scenarios)("is as on the hosted server: $name", async ({ steps }) => {
    const session = await Watched.begin();
    for (const step of steps) {
      await session.take(step);
      const { asked, shown, last, events } = step;
      expect({ asked: session.asked(), shown: session.shown(), ...session.stored() }).toEqual({
        asked,
        shown,
        last,
        events,
      });
    }
  });

  it("is not what the session wakes up with", async () => {
    const session = await Watched.begin();
    await session.app.arrivingBrowser();
    session.asked();
    await session.show("present", session.questions[0]);
    session.app.evict();
    expect(screens(await session.app.arrivingBrowser("admin", "late"))).toEqual([GOLDEN.first]);
  });

  it("is put away without the question that it answers", async () => {
    const session = await Watched.begin();
    expect(Object.keys(session.screen()).sort()).toEqual(["screen", "ts", "type"]);
  });

  it("is not asked of the agent of a tunnel", async () => {
    const app = new Deployment();
    const agent = await app.connect("/tunnel/s1", { token: WORKER_TOKEN });
    agent.take();
    agent.bytes.splice(0);
    await app.arrivingBrowser();
    expect([agent.take(), agent.bytes]).toEqual([[], []]);
  });

  it("is what the worker shows to all, for who came before it", async () => {
    const app = new Deployment();
    const early = await app.arrivingBrowser();
    early.take();
    const worker = await app.worker();
    expect(worker.take().filter(({ type }) => type === "snapshot_req")).toHaveLength(1);
    await app.say(worker, { type: "snapshot", screen: "first" });
    expect(screens(early)).toEqual(["first"]);
  });
});
