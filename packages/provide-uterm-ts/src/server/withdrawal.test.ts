//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** How long whatever is open stays so, whoever judges it. */

import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { recording } from "../testing/recording-logger.ts";
import { known } from "../testing/socket-harness.ts";
import { WITHDRAWN } from "../testing/withdrawn.ts";
import {
  CHANGED,
  type End,
  type Judge,
  LINK_ENDED,
  Patience,
  RECHECK_EVERY_S,
  SIGNED_OUT,
  TUNNEL_ENDED,
  UNANSWERED,
  Visit,
  Visits,
} from "./withdrawal.ts";

const { every_s, patience, ends } = WITHDRAWN;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
});
afterEach(() => {
  vi.useRealTimers();
});

it("is told of its end as by the reference", () => {
  const said = ({ code, reason }: End) => ({ code, reason });
  const names = {
    link: LINK_ENDED,
    changed: CHANGED,
    unanswered: UNANSWERED,
    "signed out": SIGNED_OUT,
    tunnel: TUNNEL_ENDED,
  };
  expect(Object.fromEntries(Object.entries(names).map(([name, end]) => [name, said(end)]))).toEqual(
    Object.fromEntries(Object.entries(ends).map(([name, { code, reason }]) => [name, { code, reason }])),
  );
  for (const end of Object.values(names)) {
    const { status, detail } = end;
    expect([status, detail]).toEqual(
      end === SIGNED_OUT ? [401, "authentication required"] : [403, "insufficient privileges"],
    );
  }
});

describe("patience", () => {
  it.each(patience)("$name", ({ steps }) => {
    let now = 0;
    const one = new Patience(() => now);
    for (const step of steps) {
      if ("answered" in step) {
        one.answered();
      } else {
        now = step.at;
        expect(one.pause() ?? null).toBe(step.again_in_s);
      }
    }
  });
});

/** A judge that says what it is told to, and everything that it has open. */
function guard() {
  let now = 0;
  const verdict = vi.fn(async (_visit: Visit): Promise<End | undefined> => undefined);
  const judge = {
    letIn: vi.fn(() => true),
    lost: vi.fn((_visit: Visit) => false),
    cutOff: vi.fn((_visit: Visit) => false),
    wallNow: () => now,
    goodForS: vi.fn(() => Number.POSITIVE_INFINITY),
    judge: verdict,
  } satisfies Judge;
  const log = recording();
  const visits = new Visits(judge, log.logger, () => now);
  return {
    judge,
    verdict,
    visits,
    log,
    come(sessionId = "s1") {
      const visit = new Visit(sessionId, "terminal", { principal: known("alice", ["viewer"]) });
      visits.open(visit);
      return visit;
    },
    async pass(seconds: number) {
      now += seconds;
      await vi.advanceTimersByTimeAsync(seconds * 1000);
    },
  };
}

describe("whatever is open", () => {
  it("is judged by the clock, and not before it was let in", async () => {
    const { visits, verdict, judge, come, pass } = guard();
    expect(RECHECK_EVERY_S).toBe(every_s);
    const visit = come();
    judge.letIn.mockReturnValue(false);
    await visits.settle(visit);
    await pass(every_s);
    expect(verdict).not.toHaveBeenCalled();
    judge.letIn.mockReturnValue(true);
    await visits.settle(visit);
    await pass(every_s - 0.001);
    expect(verdict).not.toHaveBeenCalled();
    await pass(0.001);
    expect(verdict.mock.calls).toEqual([[visit]]);
    await visits.settle(visit);
    await pass(every_s);
    expect(verdict).toHaveBeenCalledTimes(2);
    visits.close(visit);
    await pass(every_s);
    expect(verdict).toHaveBeenCalledTimes(2);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("is judged as soon as something of it expires", async () => {
    const { visits, verdict, judge, come, pass } = guard();
    judge.goodForS.mockReturnValue(7);
    await visits.settle(come());
    await pass(6.999);
    expect(verdict).not.toHaveBeenCalled();
    await pass(0.001);
    expect(verdict).toHaveBeenCalledOnce();
    judge.goodForS.mockReturnValue(Number.POSITIVE_INFINITY);
    await pass(7);
    await pass(every_s - 1);
    expect(verdict).toHaveBeenCalledTimes(2);
  });

  it("is judged at once when its session changes, and that of nobody else", async () => {
    const { visits, verdict, come, pass, log } = guard();
    const [visit, other] = [come(), come("s2")];
    await visits.settle(visit);
    await visits.settle(other);
    const ended = vi.fn();
    visit.whenEnded.push(ended);
    visits.sessionChanged("s1");
    visits.sessionChanged("nobody is here");
    await pass(0);
    expect(verdict.mock.calls).toEqual([[visit]]);
    verdict.mockResolvedValue(CHANGED);
    visits.sessionChanged("s1");
    await pass(0);
    expect([visit.end, other.end]).toEqual([CHANGED, undefined]);
    expect(ended.mock.calls).toEqual([[CHANGED]]);
    expect(log.events("withdrawal_ended")).toEqual([{ session_id: "s1", door: "terminal", code: 4403 }]);
    // It ends once, whatever comes after, and is not looked at again.
    expect(visit.finish(LINK_ENDED)).toBe(false);
    visits.sessionChanged("s1");
    await pass(every_s - 1);
    expect(verdict).toHaveBeenCalledTimes(2);
    expect(visit.end).toBe(CHANGED);
    // Only the other one is still watched.
    expect(vi.getTimerCount()).toBe(1);
  });

  it("is watched no more once it has ended, or was closed", async () => {
    const { visits, judge, come, pass } = guard();
    const [ended, closed, endedFirst, closedFirst] = [come(), come(), come(), come()];
    await visits.settle(ended);
    await visits.settle(closed);
    expect(vi.getTimerCount()).toBe(2);
    ended.finish(CHANGED);
    visits.close(closed);
    await pass(0);
    expect(vi.getTimerCount()).toBe(0);
    endedFirst.finish(CHANGED);
    visits.close(closedFirst);
    await visits.settle(endedFirst);
    await visits.settle(closedFirst);
    expect([endedFirst.settled, closedFirst.settled]).toEqual([undefined, undefined]);
    // Whether they had been let in is not asked any more.
    expect(judge.letIn).toHaveBeenCalledTimes(2);
  });

  it("rests no longer when it has ended already", async () => {
    const { visits, verdict, judge, come, pass } = guard();
    judge.lost.mockReturnValue(true);
    verdict.mockResolvedValue(CHANGED);
    const visit = come();
    await visits.settle(visit);
    await pass(0);
    expect([visit.end, vi.getTimerCount()]).toEqual([CHANGED, 0]);
  });

  it("keeps no server up that has nothing else to do", async () => {
    const { visits, come } = guard();
    const timers = vi.spyOn(globalThis, "setTimeout");
    onTestFinished(() => timers.mockRestore());
    const visit = come();
    await visits.settle(visit);
    visits.lookAgainInTime(visit);
    expect(timers.mock.results.map(({ value }) => value.hasRef())).toEqual([false, false]);
  });

  it("is looked at in time while nothing is decided, unless it is over by then", async () => {
    const { visits, verdict, judge, come, pass } = guard();
    judge.goodForS.mockReturnValue(5);
    const [visit, over] = [come(), come()];
    visits.lookAgainInTime(visit);
    visits.lookAgainInTime(over);
    visits.close(over);
    expect(vi.getTimerCount()).toBe(1);
    await pass(4.999);
    expect(verdict).not.toHaveBeenCalled();
    await pass(0.001);
    expect(verdict.mock.calls).toEqual([[visit]]);
  });

  it("is judged once more before it goes on, when something changed while it was let in", async () => {
    const { visits, verdict, judge, come } = guard();
    judge.letIn.mockReturnValue(false);
    const visit = come();
    visits.sessionChanged("s1");
    expect(verdict).not.toHaveBeenCalled();
    judge.letIn.mockReturnValue(true);
    verdict.mockResolvedValue(CHANGED);
    await visits.settle(visit);
    expect(visit.end).toBe(CHANGED);
    await visits.settle(visit);
    expect(verdict).toHaveBeenCalledOnce();
  });

  it.each(["lost", "cutOff"] as const)("is judged at once by somebody who comes when it is %s", async (how) => {
    const { visits, verdict, judge, come } = guard();
    judge[how].mockReturnValue(true);
    await visits.settle(come());
    expect(verdict).toHaveBeenCalledOnce();
  });

  it("is judged when nobody has settled it yet, as a request that waits", async () => {
    const { visits, verdict, come, pass } = guard();
    verdict.mockResolvedValue(CHANGED);
    const visit = come();
    visits.sessionChanged("s1");
    await pass(0);
    expect(visit.end).toBe(CHANGED);
  });

  it("is judged again when something changes while it is judged", async () => {
    const { visits, verdict, come, pass } = guard();
    const visit = come();
    await visits.settle(visit);
    let answer: (end: End | undefined) => void = () => undefined;
    verdict.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    visits.sessionChanged("s1");
    await pass(0);
    visits.sessionChanged("s1");
    answer(undefined);
    await pass(0);
    expect(verdict).toHaveBeenCalledTimes(2);
  });

  it("ends when its session is another one's, who judged it or not", async () => {
    const { visits, verdict, judge, come } = guard();
    judge.letIn.mockReturnValue(false);
    const [visit, other] = [come(), come("s2")];
    visits.sessionCreated("s1");
    await visits.settle(visit);
    expect([visit.end, other.end]).toEqual([CHANGED, undefined]);
    expect(verdict).not.toHaveBeenCalled();
  });

  it("is looked at when a key is good no more, if that is what opened it", async () => {
    const { visits, verdict, judge, come, pass } = guard();
    const [visit, other] = [come(), come("s2")];
    await visits.settle(visit);
    await visits.settle(other);
    judge.lost.mockImplementation((one) => one === visit);
    visits.rightWithdrawn();
    await pass(0);
    expect(verdict.mock.calls).toEqual([[visit]]);
  });

  it("ends when the viewers of its session are sent away, and is counted once", async () => {
    const { visits, judge, come } = guard();
    const [viewer, owner, elsewhere] = [come(), come(), come("s2")];
    judge.cutOff.mockImplementation((one) => one !== owner);
    expect(visits.viewersRevoked("s1")).toBe(1);
    expect(visits.viewersRevoked("s1")).toBe(0);
    expect([viewer.end, owner.end, elsewhere.end]).toEqual([LINK_ENDED, undefined, undefined]);
  });

  it("is let go of when it is gone, which nobody has to say", async () => {
    const { visits, verdict, come, pass } = guard();
    const visit = come();
    const over = vi.fn();
    visit.whenOver.push(over);
    let isGone = false;
    visit.isGone = () => isGone;
    await visits.settle(visit);
    await pass(every_s);
    expect([visits.of("s1"), over.mock.calls.length]).toEqual([[visit], 0]);
    isGone = true;
    await pass(every_s);
    expect(visits.of("s1")).toEqual([]);
    expect(verdict).toHaveBeenCalledOnce();
    visits.close(visit);
    expect(over).toHaveBeenCalledOnce();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("is not judged any more once the server stops", async () => {
    const { visits, verdict, come, pass } = guard();
    const all = [come(), come(), come("s2")];
    await Promise.all(all.map((visit) => visits.settle(visit)));
    expect(visits.all()).toEqual(all);
    visits.closeAll();
    await pass(every_s);
    expect(visits.all()).toEqual([]);
    expect(verdict).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
    await visits.settle(all[0] as Visit);
    expect(all[0]?.finish(CHANGED)).toBe(false);
  });

  it("hears nothing of a verdict that comes too late", async () => {
    const { visits, verdict, come, pass, log } = guard();
    const visit = come();
    const told = vi.fn();
    visit.whenEnded.push(told);
    await visits.settle(visit);
    verdict.mockImplementationOnce(async () => {
      visits.close(visit);
      return CHANGED;
    });
    visits.sessionChanged("s1");
    await pass(0);
    expect(told).not.toHaveBeenCalled();
    expect(log.events("withdrawal_ended")).toEqual([]);
  });
});

describe("whatever nobody judges", () => {
  it("is asked about less and less often, and ends after five minutes", async () => {
    const { visits, verdict, come, pass, log } = guard();
    verdict.mockRejectedValue(new Error("session.read: away"));
    const visit = come();
    await visits.settle(visit);
    await pass(every_s);
    const asked = [0];
    let calls = 1;
    for (let second = 1; second <= 300; second += 1) {
      expect(visit.end).toBeUndefined();
      await pass(1);
      if (verdict.mock.calls.length > calls) {
        calls = verdict.mock.calls.length;
        asked.push(second);
      }
    }
    const [silence] = patience;
    expect(asked).toEqual(silence?.steps.map((step) => ("at" in step ? step.at : undefined)));
    expect(visit.end).toBe(UNANSWERED);
    const about = { session_id: "s1", door: "terminal", error: "session.read: away" };
    const said = log.events("withdrawal_no_answer");
    expect(said).toEqual(
      silence?.steps.map((step) => ({ ...about, again_in_s: "at" in step ? step.again_in_s : undefined })),
    );
    await pass(every_s);
    expect(verdict).toHaveBeenCalledTimes(calls);
  });

  it("goes on as before after an answer", async () => {
    const { visits, verdict, come, pass } = guard();
    const visit = come();
    await visits.settle(visit);
    verdict.mockRejectedValueOnce(new Error("away"));
    await pass(every_s);
    await pass(1);
    expect(verdict).toHaveBeenCalledTimes(2);
    await pass(every_s - 1);
    expect(verdict).toHaveBeenCalledTimes(2);
    await pass(1);
    expect(verdict).toHaveBeenCalledTimes(3);
    expect(visit.end).toBeUndefined();
  });

  it("has five minutes again after an answer", async () => {
    const { visits, verdict, come, pass } = guard();
    const visit = come();
    await visits.settle(visit);
    verdict.mockRejectedValue(new Error("away"));
    await pass(every_s);
    for (let second = 0; second < 299; second += 1) {
      await pass(1);
    }
    verdict.mockResolvedValueOnce(undefined);
    visits.changed(visit);
    await pass(0);
    for (let second = 0; second < 299; second += 1) {
      await pass(1);
    }
    expect(visit.end).toBeUndefined();
  });

  it("is judged when something of it expires, however long there is to wait", async () => {
    const { visits, verdict, judge, come, pass } = guard();
    await visits.settle(come());
    verdict.mockRejectedValue(new Error("away"));
    await pass(every_s);
    judge.goodForS.mockReturnValue(0.5);
    await pass(1);
    expect(verdict).toHaveBeenCalledTimes(2);
    await pass(0.5);
    expect(verdict).toHaveBeenCalledTimes(3);
  });
});
