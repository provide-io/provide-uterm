//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the object asks the worker of a session, and for whom the answer is.
 *
 * What is stored of the screen is the last snapshot, and a worker that sends its
 * output only may not have sent one for hours. So the worker itself is asked for
 * whoever joins and for whoever fell behind, and the answer, which is told by the
 * id of its question, goes to them and to nobody else: nobody may notice, least of
 * all the holder of a hijack, who may be waiting for a certain screen. A worker
 * that does not send the id back answers everybody.
 */

import { SCREEN_QUESTION_LOST_S, SCREEN_QUESTION_PREFIX } from "../bridge/contracts.ts";
import { isForThoseWhoWait } from "../hub/screen-for-one.ts";
import { isTunnel } from "./attachment.ts";
import type { SessionFrame } from "./frame-stream.ts";
import type { Session } from "./session.ts";
import { wsKey } from "./socket-registry.ts";
import { monotonicNow, wallNow } from "./workerd.ts";

/** The questions of one session. */
export class SessionQuestions {
  readonly #session: Session;
  /** The browsers for which the worker was asked for its present screen. */
  #waiting = new Set<string>();
  /** When it was asked last. */
  #askedAt: number | undefined;

  constructor(session: Session) {
    this.#session = session;
  }

  /** Ask the worker for the whole screen, for everybody. */
  screen(): void {
    this.#ask("snapshot_req");
  }

  /** Ask the worker what it makes of the screen. @returns Whether there is one that was asked. */
  analysis(): boolean {
    return this.#ask("analyze_req");
  }

  /**
   * Have the worker's present screen shown to these browsers, and to nobody else.
   *
   * Many who join at once are one question: the answer comes after them in what
   * the worker sends. The object's own shell, in whose session there is no worker,
   * puts its screen away with each output, and a tunnel's agent answers nothing, so
   * that what is known of theirs is all there is.
   */
  screenFor(browsers: Iterable<string>): void {
    const { worker, browsers: here } = this.#session;
    if (worker === undefined || isTunnel(worker)) {
      return;
    }
    // Whoever left meanwhile is forgotten here, for a worker may never answer.
    const all = new Set([...this.#waiting, ...browsers]);
    this.#waiting = new Set(here.map((socket) => wsKey(socket)).filter((id) => all.has(id)));
    const now = monotonicNow();
    if (this.#askedAt === undefined || now - this.#askedAt >= SCREEN_QUESTION_LOST_S) {
      this.#askedAt = now;
      this.#ask("snapshot_req", SCREEN_QUESTION_PREFIX);
    }
  }

  /** Take a snapshot of the worker. @returns What is for everybody, if it is. */
  take({ req_id: answers, ...screen }: SessionFrame): SessionFrame | undefined {
    if (!isForThoseWhoWait(answers)) {
      this.#session.state.snapshot = screen;
      return screen;
    }
    const waiting = this.#waiting;
    this.forget();
    this.#session.broadcast(screen, (socket) => waiting.has(wsKey(socket)));
    return undefined;
  }

  /** There is no question out any more. */
  forget(): void {
    this.#waiting = new Set();
    this.#askedAt = undefined;
  }

  #ask(type: string, prefix = ""): boolean {
    return this.#session.sendWorker({ type, req_id: `${prefix}${crypto.randomUUID()}`, ts: wallNow() });
  }
}
