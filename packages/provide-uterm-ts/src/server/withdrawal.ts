//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What is open ends with the right to it.
 *
 * Port of the Python module `provide.uterm.server.withdrawal`. Whatever stays
 * open is a {@link Visit}, whichever kind it is: a terminal, a console, an event
 * stream, a request that waits, a lease, the agent of a tunnel. All of them are judged again when
 * something changes that they rest on, when that expires, and by the clock. Who
 * may stay is for a {@link Judge} to say, and what an end looks like for whoever
 * opened it: `open-doors.ts` for sockets and requests, `lease-end.ts` for leases.
 * The rules are in `docs/security-considerations.md`.
 */

import type { BrowserRole } from "../hub/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import type { Logger } from "../telemetry/index.ts";

/** How long whatever is open goes unjudged at most, in seconds. */
export const RECHECK_EVERY_S = 60;

/** How long nobody answers before everything ends that depends on the answer, in seconds. */
const GIVE_UP_AFTER_S = 300;

/** How long it takes to ask again the first time, in seconds. */
const FIRST_RETRY_S = 1;

/** How a visit ends: the close of a socket, or the refusal of a request. */
export interface End {
  readonly code: number;
  readonly reason: string;
  readonly status: number;
  readonly detail: string;
}

const REFUSED = { status: 403, detail: "insufficient privileges" };

/**
 * The link that opened this is good no more.
 *
 * 4410 echoes HTTP 410 Gone: the grant existed, exists no longer, and nothing is
 * gained by connecting again. The reason is generic on purpose: whoever embeds
 * this knows why and can say so.
 */
export const LINK_ENDED: End = { code: 4410, reason: "viewer access revoked", ...REFUSED };

/**
 * They may do less than what this was opened for.
 *
 * 4403 echoes HTTP 403. To connect again gives them what is left.
 */
export const CHANGED: End = { code: 4403, reason: "your access to this session has changed", ...REFUSED };

/** Nobody has said for too long whether they may stay. */
export const UNANSWERED: End = { ...CHANGED, reason: "your access to this session cannot be checked" };

/**
 * The sign-in has run out that this was opened with.
 *
 * 4401 echoes HTTP 401: come back, and sign in anew.
 */
export const SIGNED_OUT: End = {
  code: 4401,
  reason: "your sign-in has ended",
  status: 401,
  detail: "authentication required",
};

/** The token that an agent runs its tunnel with was taken back. */
export const TUNNEL_ENDED: End = { ...LINK_ENDED, reason: "the token of this tunnel is no longer valid" };

/** How long to go on without an answer. */
export class Patience {
  readonly #now: () => number;
  #silentSince: number | undefined;
  #pause = FIRST_RETRY_S;

  /** @param now Monotonic seconds. */
  constructor(now: () => number) {
    this.#now = now;
  }

  /** There was one, and all is forgotten. */
  answered(): void {
    this.#silentSince = undefined;
  }

  /** How long to wait before asking again, after no answer; nothing once it is enough. */
  pause(): number | undefined {
    const now = this.#now();
    if (this.#silentSince === undefined) {
      this.#silentSince = now;
      this.#pause = FIRST_RETRY_S;
    }
    const left = this.#silentSince + GIVE_UP_AFTER_S - now;
    if (left <= 0) {
      return undefined;
    }
    const pause = Math.min(this.#pause, left);
    this.#pause = Math.min(this.#pause * 2, RECHECK_EVERY_S);
    return pause;
  }
}

/** What somebody has open: the terminal, a console, something they read, a lease, or the tunnel they are the agent of. */
export type Door = "terminal" | "console" | "reader" | "lease" | "agent";

/** Who somebody is, and the token of the link that they came by. */
export interface Visitor {
  principal: ServerPrincipal;
  share?: { token: string } | undefined;
}

/** One thing that is open. */
export class Visit {
  readonly sessionId: string;
  readonly door: Door;
  visitor: Visitor;
  /** The tunnel's own token, that its agent came with. It has no other right to the tunnel, whoever it is. */
  agentToken: string | undefined;
  /** What they were let in as at a terminal. */
  role: BrowserRole | undefined;
  /** Whether they were at a terminal without a session behind it. */
  isAdhoc = false;
  /** Whether they have no part in the session, once that was asked. */
  onlyWatches: boolean | undefined;
  /** How it ended, if it did. */
  end: End | undefined;
  /** Whether something has changed that it has not been judged by. */
  isChanged = false;
  /** Whether nothing is open any more, and nobody has to be told of an end. */
  isOver = false;
  /** Whether that is so, for what nobody closes. */
  isGone: () => boolean = () => false;
  /** Told once when it is ended from here. */
  readonly whenEnded: ((end: End) => void)[] = [];
  /** Told once when it is over, however that came about. */
  readonly whenOver: (() => void)[] = [];
  /** Done once it is watched, or has ended instead. */
  settled: Promise<void> | undefined;
  #wake: () => void = () => undefined;

  constructor(sessionId: string, door: Door, visitor: Visitor) {
    this.sessionId = sessionId;
    this.door = door;
    this.visitor = visitor;
  }

  /** End it now. False if it had ended before, which is how it stays. */
  finish(end: End): boolean {
    if (this.end !== undefined || this.isOver) {
      return false;
    }
    this.end = end;
    this.#wake();
    for (const told of this.whenEnded) {
      told(end);
    }
    return true;
  }

  /** It is not what it was judged by. */
  change(): void {
    this.isChanged = true;
    this.#wake();
  }

  /** It is over. */
  close(): void {
    this.isOver = true;
    this.#wake();
    for (const told of this.whenOver.splice(0)) {
      told();
    }
  }

  /** Until something happens to it, or `seconds` have gone by. */
  rest(seconds: number): Promise<void> {
    if (this.isChanged || this.end !== undefined || this.isOver) {
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      const timer = setTimeout(resolve, Math.ceil(seconds * 1000));
      // It keeps no server up that has nothing else to do.
      timer.unref();
      this.#wake = () => {
        clearTimeout(timer);
        resolve();
      };
    });
  }
}

/** Knows what is left of a right. */
export interface Judge {
  /** Whether it has been decided that `visit` may be. */
  letIn(visit: Visit): boolean;
  /** Whether the link, the key, the sign-in or the token that opened `visit` is good no more. Nobody has to be asked. */
  lost(visit: Visit): boolean;
  /** Whether `visit` is a viewer's of the session whose tokens were revoked. */
  cutOff(visit: Visit): boolean;
  /** Wall seconds on the same clock as the expiry times. */
  wallNow(): number;
  /** Seconds until the first expiry after the check began; zero if it happened during the check. */
  goodForS(visit: Visit, startedS?: number): number;
  /**
   * How `visit` ends, if it does.
   *
   * Rejects with whatever kept it from finding out.
   */
  judge(visit: Visit): Promise<End | undefined>;
}

/** Everything that is open. */
export class Visits {
  readonly #judge: Judge;
  readonly #logger: Logger;
  readonly #now: () => number;
  readonly #open = new Map<string, Set<Visit>>();
  /** How often something was not what it had been, whoever was there then. */
  changes = 0;

  /** @param now Monotonic seconds. */
  constructor(judge: Judge, logger: Logger, now: () => number = () => performance.now() / 1000) {
    this.#judge = judge;
    this.#logger = logger;
    this.#now = now;
  }

  /** What is open of a session. */
  of(sessionId: string): Visit[] {
    return [...(this.#open.get(sessionId) ?? [])];
  }

  /** Everything, of all sessions. */
  all(): Visit[] {
    return [...this.#open.values()].flatMap((visits) => [...visits]);
  }

  /** Somebody is at the door. From here on no change goes past them. */
  open(visit: Visit): void {
    const visits = this.#open.get(visit.sessionId) ?? new Set();
    this.#open.set(visit.sessionId, visits.add(visit));
  }

  /**
   * Have `visit` watched from now on, if it was let in.
   *
   * Nothing that changed while that was decided is lost: then it is judged once
   * more before this resolves.
   */
  async settle(visit: Visit): Promise<void> {
    if (visit.settled === undefined && (visit.end !== undefined || visit.isOver || !this.#judge.letIn(visit))) {
      return;
    }
    visit.settled ??= this.#begin(visit);
    await visit.settled;
  }

  async #begin(visit: Visit): Promise<void> {
    const patience = new Patience(this.#now);
    let waitS = this.#untilNext(visit, RECHECK_EVERY_S);
    if (visit.isChanged || this.#judge.lost(visit) || this.#judge.cutOff(visit)) {
      waitS = await this.#look(visit, patience);
    }
    void this.#watch(visit, patience, waitS);
  }

  /** Have `visit` looked at again in time, though nothing was decided about it: it may wait for long before. */
  lookAgainInTime(visit: Visit): void {
    const timer = setTimeout(() => this.changed(visit), Math.ceil(this.#untilNext(visit, RECHECK_EVERY_S) * 1000));
    timer.unref();
    visit.whenOver.push(() => clearTimeout(timer));
  }

  /** It is over. */
  close(visit: Visit): void {
    const visits = this.#open.get(visit.sessionId);
    if (visits?.delete(visit) !== true) {
      return;
    }
    if (visits.size === 0) {
      this.#open.delete(visit.sessionId);
    }
    visit.close();
  }

  /** Look after nothing any more. */
  closeAll(): void {
    for (const visit of this.all()) {
      this.close(visit);
    }
  }

  /** Something that `visit` rests on is not what it was. */
  changed(visit: Visit): void {
    visit.change();
    // One that has been answered nothing yet is judged as well.
    void this.settle(visit);
  }

  /** The session, or the links to it, are not what they were. */
  sessionChanged(sessionId: string): void {
    this.changes++;
    for (const visit of this.of(sessionId)) {
      this.changed(visit);
    }
  }

  /** What was open is of another session, that had this id before. */
  sessionCreated(sessionId: string): void {
    this.changes++;
    for (const visit of this.of(sessionId)) {
      visit.finish(CHANGED);
    }
  }

  /** Something is good no more that may have opened anything, such as an API key. */
  rightWithdrawn(): void {
    for (const visit of this.all()) {
      if (this.#judge.lost(visit)) {
        this.changed(visit);
      }
    }
  }

  /** End what viewers have open whose tokens were just revoked, and say how much that was. */
  viewersRevoked(sessionId: string): number {
    return this.of(sessionId).filter((visit) => this.#judge.cutOff(visit) && visit.finish(LINK_ENDED)).length;
  }

  #untilNext(visit: Visit, pauseS: number, startedS?: number): number {
    return Math.min(pauseS, this.#judge.goodForS(visit, startedS));
  }

  async #watch(visit: Visit, patience: Patience, firstWaitS: number): Promise<void> {
    let waitS = firstWaitS;
    for (;;) {
      await visit.rest(waitS);
      if (visit.end !== undefined || visit.isOver) {
        return;
      }
      if (visit.isGone()) {
        this.close(visit);
        return;
      }
      waitS = await this.#look(visit, patience);
    }
  }

  /** Judge `visit`, and end it if that is the verdict; how many seconds until the next time. */
  async #look(visit: Visit, patience: Patience): Promise<number> {
    const about = { session_id: visit.sessionId, door: visit.door };
    // Before anybody is asked: what changes meanwhile is asked about again.
    visit.isChanged = false;
    const startedS = this.#judge.wallNow();
    let end: End | undefined;
    try {
      end = await this.#judge.judge(visit);
    } catch (error) {
      const pause = patience.pause();
      this.#logger.warn(
        { ...about, error: (error as Error).message, again_in_s: pause ?? null },
        "withdrawal_no_answer",
      );
      if (pause === undefined) {
        visit.finish(UNANSWERED);
      }
      return this.#untilNext(visit, pause ?? 0);
    }
    patience.answered();
    if (end !== undefined && visit.finish(end)) {
      this.#logger.info({ ...about, code: end.code }, "withdrawal_ended");
    }
    return this.#untilNext(visit, RECHECK_EVERY_S, startedS);
  }
}
