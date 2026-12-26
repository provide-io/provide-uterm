//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a session says while a browser of it is still being greeted.
 *
 * Port of the Python module `provide.uterm.server.bridge.hub.startup_backlog`.
 *
 * The hello, the state of the hijack, who is there and the last screen come
 * first, and each is as of the browser's registration. So whatever is broadcast
 * after that is in none of them, and is held for the browser until it has them:
 * output in its order, up to the screen that stands for it.
 *
 * Two are not held as they are. Of the states of a hijack only that there was
 * one, because its owner is "me" for one browser and "other" for the rest, so it
 * is made when it is delivered. And a `presence_update` not at all: it says where
 * a cursor is, and the next one says it again.
 *
 * What is held has the bound of the browser's outbox, and past it the same
 * happens: output gives way to the last screen, and a browser for which too much
 * is left even so is closed.
 */

import { MSG_PRESENCE_UPDATE } from "../deckmux/protocol.ts";
import {
  encodeBrowserFrame,
  HIJACK_STATE_FRAME_TYPE,
  type HijackStanding,
  hijackStateFrame,
  isFor,
} from "./browser-frames.ts";
import type { Connection, WorkerTermState } from "./models.ts";
import { carriesOutput, type OutputRules, redactFrameFields } from "./output-redaction.ts";
import type { WorkerRegistry } from "./registry.ts";
import { CLOSE_TOO_SLOW, TOO_SLOW, Waiting } from "./waiting.ts";

type Frame = Record<string, unknown>;

/** Raised when more is held for a browser than may wait. Whoever greets it closes it. */
export class BacklogTooLongError extends Error {
  readonly code = CLOSE_TOO_SLOW;

  constructor() {
    super(TOO_SLOW);
    this.name = "BacklogTooLongError";
  }
}

/** What one browser is told once it is greeted. */
export class StartupBacklog {
  readonly waiting = new Waiting<Frame>();
  /** More was said than may wait, and none of it output. */
  isTooLong = false;

  /** Hold `frame`, which is `chars` long as it is sent. */
  hold(frame: Frame, chars: number): void {
    const output = frame.type === "term" || frame.type === "snapshot";
    if (frame.type === "snapshot") {
      this.waiting.forget((held) => held.output);
    } else if (frame.type === HIJACK_STATE_FRAME_TYPE) {
      this.waiting.forget((held) => held.frame.type === HIJACK_STATE_FRAME_TYPE);
    }
    this.isTooLong ||= !this.waiting.keep({ frame, chars, output });
  }
}

/** The browsers that are being greeted, and what is held for each. */
export interface StartingBrowsers {
  /** Browsers that have connected but not finished their handshake. */
  startupPendingBrowsers: Set<Connection>;
  /** What each of those browsers has missed. */
  startupPendingFrames: Map<Connection, StartupBacklog>;
}

/** Hold `frame` for every browser of `state` that is still being greeted, or for those of them in `only`. */
export function holdForStarting(
  hub: StartingBrowsers,
  state: WorkerTermState,
  frame: Frame,
  only?: ReadonlySet<Connection>,
): void {
  const starting = [...state.browsers.keys()].filter(
    (ws) => hub.startupPendingBrowsers.has(ws) && isFor(ws, frame) && only?.has(ws) !== false,
  );
  if (starting.length === 0 || frame.type === MSG_PRESENCE_UPDATE) {
    return;
  }
  const chars = encodeBrowserFrame(frame).length;
  for (const ws of starting) {
    const backlog = hub.startupPendingFrames.get(ws) ?? new StartupBacklog();
    hub.startupPendingFrames.set(ws, backlog);
    backlog.hold(frame, chars);
  }
}

/** What is asked of the hub when a browser was greeted. */
export interface GreetedHub extends StartingBrowsers, HijackStanding {
  registry: WorkerRegistry<WorkerTermState>;
  /** The output policy, where one is configured. */
  readonly outputRules?: OutputRules;
  /** Have the worker's present screen shown to one browser. */
  requestScreenFor(workerId: string, ws: Connection): Promise<void>;
}

/**
 * Tell `ws` what was held for it, and let it hear the broadcasts from there on.
 *
 * It stays pending until nothing is held any more, so that a frame that is
 * broadcast meanwhile takes its place behind the others.
 *
 * @throws {BacklogTooLongError} When too much is held.
 * @throws When the output policy cannot be asked. Both end the connection.
 */
export async function tellBacklog(hub: GreetedHub, workerId: string, ws: Connection): Promise<void> {
  for (;;) {
    const backlog = hub.startupPendingFrames.get(ws);
    hub.startupPendingFrames.delete(ws);
    if (backlog === undefined) {
      // One that disconnected meanwhile is left pending on purpose.
      if (hub.registry.get(workerId)?.browsers.has(ws) === true) {
        hub.startupPendingBrowsers.delete(ws);
      }
      return;
    }
    if (backlog.isTooLong) {
      throw new BacklogTooLongError();
    }
    const { missed } = backlog.waiting;
    const frames: Frame[] = [];
    const screen = hub.registry.get(workerId)?.lastSnapshot;
    if (missed && screen !== undefined) {
      frames.push({ ...screen, type: "snapshot" });
    }
    for (let frame = backlog.waiting.take(); frame !== undefined; frame = backlog.waiting.take()) {
      frames.push(frame);
    }
    if (!(await tell(hub, workerId, ws, frames))) {
      return;
    }
    if (missed) {
      await hub.requestScreenFor(workerId, ws);
    }
  }
}

/** Send `frames` as `ws` may see them now. False if it takes them no more. */
async function tell(hub: GreetedHub, workerId: string, ws: Connection, frames: readonly Frame[]): Promise<boolean> {
  const role = hub.registry.get(workerId)?.browsers.get(ws);
  // Asked once, and before anything is sent: a policy that fails is not to have shown a part.
  const rules = frames.some(carriesOutput) ? await hub.outputRules?.({ workerId, ws, role }) : undefined;
  // Cast rather than guard: the router already treats `state.browsers` as
  // sockets that can be written to, and one that cannot is a dead socket
  // either way -- calling through lands in the catch below.
  const sender = ws as { sendText: (payload: string) => Promise<void> };
  for (const held of frames) {
    let frame = held;
    if (held.type === HIJACK_STATE_FRAME_TYPE) {
      const state = hub.registry.get(workerId);
      if (state === undefined) {
        // A worker that has gone has no state to tell of.
        continue;
      }
      frame = hijackStateFrame(hub, state, ws);
    } else if (rules !== undefined && rules.length > 0) {
      frame = redactFrameFields(held, rules);
    }
    try {
      await sender.sendText(encodeBrowserFrame(frame));
    } catch {
      // It is gone. It stays pending, so that no broadcast is sent to it; whoever
      // sees it disconnect clears both.
      hub.startupPendingFrames.delete(ws);
      return false;
    }
  }
  return true;
}
