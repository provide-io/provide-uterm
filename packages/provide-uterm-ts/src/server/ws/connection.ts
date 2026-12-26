//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A WebSocket once it is open, without saying whose.
 *
 * The runtime that accepted the upgrade makes one, and the handlers here talk
 * through it: Node's is in `node-socket.ts`. Pulled rather than pushed, so that
 * a handler that is busy reads nothing more and the peer is made to wait.
 */

import type { WorkerSocket } from "../../hub/index.ts";

/** Longest message either side of a terminal may send, in UTF-8 bytes. */
export const MAX_WS_MESSAGE_BYTES = 1_048_576;

/** How long a peer may say nothing before its connection is ended, in seconds. */
export const WS_IDLE_TIMEOUT_S = 14_400;

/** Longest reason a close frame has room for, in UTF-8 bytes. */
const MAX_CLOSE_REASON_BYTES = 123;

/** One open WebSocket. */
export interface SocketConnection extends WorkerSocket {
  /**
   * The next message, as control-channel text: a binary one has a character for each byte.
   *
   * Nothing once the connection is over, or when none came in `idleS` seconds.
   */
  receive(idleS: number): Promise<string | undefined>;
  /** The next message as it came, text or bytes, by the rules of {@link receive}. */
  receiveMessage(idleS: number): Promise<string | Uint8Array | undefined>;
  /** Write one message. Rejects when the connection is over or its peer has stopped reading. */
  sendText(payload: string): Promise<void>;
  /** Write one message, and wait until it is on its way. Rejects when the connection is over. */
  deliver(payload: string): Promise<void>;
  /** Write one binary message, and wait until it is on its way. Rejects when the connection is over. */
  sendBytes(payload: Uint8Array): Promise<void>;
  /** End the connection. What was sent before goes out first. */
  close(code: number, reason?: string): void;
}

/**
 * Holds one conversation. The connection is closed when it returns.
 *
 * `gone` is for one that waits for something else than its peer: it is aborted
 * when the peer has left, or the server stops.
 */
export type SocketHandler = (connection: SocketConnection, gone: AbortSignal) => Promise<void>;

/** `reason` as far as a close frame has room for it, never half a character. */
export function closeReason(reason: string): string {
  let size = 0;
  let fitting = "";
  for (const character of reason) {
    size += new TextEncoder().encode(character).length;
    if (size > MAX_CLOSE_REASON_BYTES) {
      break;
    }
    fitting += character;
  }
  return fitting;
}
