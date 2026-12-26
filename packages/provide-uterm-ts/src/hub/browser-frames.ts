//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a browser is sent, as one of its session's browsers. */

import { encodeControlFrame, encodeTerminalData } from "../control-channel/index.ts";
import {
  MSG_CONTROL_TRANSFER,
  MSG_PRESENCE_LEAVE,
  MSG_PRESENCE_SYNC,
  MSG_PRESENCE_UPDATE,
} from "../deckmux/protocol.ts";
import { makeHijackStateFrame } from "../frames/index.ts";
import { monoToWall } from "./frames.ts";
import type { Connection, WorkerTermState } from "./models.ts";

/** It says something else to its owner than to the rest. */
export const HIJACK_STATE_FRAME_TYPE = "hijack_state";

/**
 * Encode a message for a browser socket.
 *
 * A `term` message is raw terminal data; everything else is a framed control
 * envelope. The mirror image of the worker-bound dispatch, with the same
 * consequence reversed — a control frame sent down the terminal path would
 * render its JSON onto the user's screen.
 */
export function encodeBrowserFrame(message: Record<string, unknown>): string {
  if (String(message.type ?? "") === "term") {
    return encodeTerminalData(String(message.data ?? ""));
  }
  return encodeControlFrame(message);
}

/**
 * The owner label for a hijack-state frame, from one browser's point of view.
 *
 * Three values: `me` for the holder, `other` for anyone else, nothing for
 * nobody. It is per-recipient, so a single broadcast produces different
 * frames for different browsers.
 *
 * A REST lease is always `other`: no browser holds it, and a stale socket
 * left in the owner slot must not make that browser's UI believe it is in
 * control.
 */
export function hijackOwnerLabel(isDashboard: boolean, isRest: boolean, holdsLease: boolean): string | undefined {
  if (isDashboard && holdsLease) {
    return "me";
  }
  if (isDashboard || isRest) {
    return "other";
  }
  return undefined;
}

/**
 * All that says who is in a session, or who types in it from elsewhere: for the
 * people of its tenant, and not for whoever only watches it.
 */
const ABOUT_PEOPLE: ReadonlySet<unknown> = new Set([
  MSG_PRESENCE_SYNC,
  MSG_PRESENCE_LEAVE,
  MSG_CONTROL_TRANSFER,
  MSG_PRESENCE_UPDATE,
  "fanout_input",
]);

/**
 * Whether a browser, or whoever else reads, is there to watch a public session
 * of a tenant that its person is not of. It gets the terminal, and neither
 * meets the people in the session nor hears what they are about to do.
 */
export function onlyWatches(reader: unknown): boolean {
  return (reader as { onlyWatches?: boolean }).onlyWatches === true;
}

/** Whether `ws` is a browser that `message` is for. */
export function isFor(ws: Connection, message: Record<string, unknown>): boolean {
  return !ABOUT_PEOPLE.has(message.type) || !onlyWatches(ws);
}

/** Who may be holding a worker. */
export interface HijackStanding {
  /** Whether any hijack is active on `state`. */
  isHijacked(state: WorkerTermState): boolean;
  /** Whether a dashboard hijack is active on `state`. */
  isDashboardHijackActive(state: WorkerTermState): boolean;
  /** Whether an unexpired REST lease is held on `state`. */
  hasValidRestLease(state: WorkerTermState): boolean;
}

/** Who holds a worker, as `ws`, which is one of its browsers, is told. */
export function hijackStateFrame(hub: HijackStanding, state: WorkerTermState, ws: Connection): Record<string, unknown> {
  const isRest = hub.hasValidRestLease(state);
  // A live REST lease is the one that governs the deadline shown; the
  // dashboard expiry only applies when no REST lease is held.
  const leaseExpiresAt =
    isRest && state.hijackSession !== undefined ? state.hijackSession.leaseExpiresAt : state.hijackOwnerExpiresAt;
  return makeHijackStateFrame({
    hijacked: hub.isHijacked(state),
    owner: hijackOwnerLabel(hub.isDashboardHijackActive(state), isRest, state.hijackOwner === ws) ?? null,
    leaseExpiresAt: monoToWall(leaseExpiresAt) ?? null,
    inputMode: state.inputMode,
  }) as unknown as Record<string, unknown>;
}
