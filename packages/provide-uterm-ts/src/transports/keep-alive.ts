//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Whether the other end of a WebSocket is still there.
 *
 * A computer that sleeps or a network that breaks says no goodbye. Every socket
 * of the servers and of the clients is looked after here, as the reference has it.
 */

import type { WebSocket } from "ws";
import { WS_PING_INTERVAL } from "../defaults/index.ts";

/** What a connection is closed with whose other end does not answer. */
export const NOT_ANSWERED = { code: 1011, reason: "keepalive ping timeout" } as const;

/** How long the last word has to get out, in milliseconds. */
const LAST_WORD_MS = 1000;

/** Close `ws`, and wait for no answer. */
function giveUp(ws: WebSocket): void {
  ws.close(NOT_ANSWERED.code, NOT_ANSWERED.reason);
  setTimeout(() => ws.terminate(), LAST_WORD_MS).unref();
}

/**
 * Ask the other end of the open `ws` every 20 seconds, and close it if it said nothing in the 20 seconds after.
 *
 * Whatever it says is an answer. While nobody reads what came, its answer waits
 * behind that, and it is not held to it.
 */
export function keepAlive(ws: WebSocket): void {
  let isThere = true;
  const heard = () => {
    isThere = true;
  };
  ws.on("pong", heard);
  ws.on("message", heard);
  const asking = setInterval(() => {
    if (!isThere) {
      giveUp(ws);
      return;
    }
    isThere = ws.isPaused;
    ws.ping();
  }, WS_PING_INTERVAL * 1000);
  ws.once("close", () => clearInterval(asking));
}
