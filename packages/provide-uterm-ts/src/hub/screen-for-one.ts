//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The present screen of a session for one who has just come, and for nobody else.
 *
 * Port of the Python module `provide.uterm.server.bridge.hub.screen_for_one`.
 *
 * What the hub has stored is the last snapshot that the worker sent, and a worker
 * that sends its output only may not have sent one for hours. So the hub asks the
 * worker itself, for whoever joins and for whoever fell behind.
 *
 * The answer goes to those who wait for one. Nobody else may notice, least of all
 * the holder of a hijack, who may be waiting for a certain screen: it is not
 * stored, is no event of the session, and is told by the id of its question. A
 * worker that does not send the id back is not refused: its answer is a snapshot
 * like any other, for everybody.
 *
 * Many who join at once lead to one question. The worker's answer comes after the
 * join in its stream, so it is new enough for whoever joined while the question was
 * out.
 */

import { SCREEN_QUESTION_LOST_S, SCREEN_QUESTION_PREFIX } from "../bridge/contracts.ts";
import type { Connection, WorkerTermState } from "./models.ts";

/** Whether a snapshot with this id answers a question that was asked for somebody. */
export function isForThoseWhoWait(reqId: unknown): boolean {
  return typeof reqId === "string" && reqId.startsWith(SCREEN_QUESTION_PREFIX);
}

/**
 * Note that `ws`, a browser of the session, waits for the worker's present screen.
 *
 * @param now On the clock that does not jump, in seconds.
 * @returns Whether the worker is to be asked.
 */
export function waitForScreen(state: WorkerTermState | undefined, ws: Connection, now: number): boolean {
  // The agent of a tunnel has no answer to give.
  if (state?.workerWs === undefined || state.isTunnelWorker || !state.browsers.has(ws)) {
    return false;
  }
  // Whoever left meanwhile is forgotten here, for a worker may never answer.
  state.awaitingScreen = new Set([...state.awaitingScreen, ws].filter((waiting) => state.browsers.has(waiting)));
  if (state.screenAskedAt === undefined || now - state.screenAskedAt >= SCREEN_QUESTION_LOST_S) {
    state.screenAskedAt = now;
    return true;
  }
  return false;
}

/** Take those who wait: there is no question out any more. */
export function takeWhoWaits(state: WorkerTermState): Set<Connection> {
  clearTimeout(state.screenTimer);
  state.screenTimer = undefined;
  const waiting = state.awaitingScreen;
  state.awaitingScreen = new Set();
  state.screenAskedAt = undefined;
  return waiting;
}
