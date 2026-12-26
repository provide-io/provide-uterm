//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a session does with a single socket, and what it says in its own words. */

import { isTunnel } from "./attachment.ts";
import { frameForTunnel } from "./tunnel-socket.ts";
import { type RuntimeSocket, wallNow } from "./workerd.ts";
import { frameForWire } from "./ws-send.ts";

/** What the owner of a browser's lease begins with. */
export const BROWSER_OWNER = "browser:";

/** What a step is answered in the session of a tunnel, whose agent has nothing that could be held. */
export const NO_STEP = "a tunnel cannot be stepped";

/** `readyState` of a socket that is open. */
const OPEN = 1;

/** Whether a socket can still be sent something. */
export function isOpen(socket: RuntimeSocket): boolean {
  return socket.readyState === OPEN;
}

/** Send, and say whether that worked. */
export function trySend(socket: RuntimeSocket, message: string | Uint8Array): boolean {
  try {
    socket.send(message);
    return true;
  } catch {
    // It is closing, or gone.
  }
  return false;
}

/** Send a worker a frame, the way it speaks. One that it has no use for is as good as sent. */
export function tellWorker(worker: RuntimeSocket, frame: Record<string, unknown>): boolean {
  const message = isTunnel(worker) ? frameForTunnel(frame) : frameForWire(frame);
  return message === undefined || trySend(worker, message);
}

/** Whether what is behind a session is a tunnel. */
export const hasTunnel = ({ worker }: { worker: RuntimeSocket | undefined }): boolean =>
  worker !== undefined && isTunnel(worker);

/** Close a socket that may be closed already. */
export function tryClose(socket: RuntimeSocket, code: number, reason: string): void {
  try {
    socket.close(code, reason);
  } catch {
    // It is gone, which is what was asked for.
  }
}

/**
 * A control frame for the worker.
 *
 * A browser's lease is in the name of its resume token. The worker is told that
 * it is a browser's, and not what that browser could be resumed with.
 */
export function controlFrame(action: string, owner: string, leaseS: number): Record<string, unknown> {
  const shown = owner.startsWith(BROWSER_OWNER) ? BROWSER_OWNER.slice(0, -1) : owner;
  return { type: "control", action, owner: shown, lease_s: leaseS, ts: wallNow() };
}

/** What a plain terminal is shown of a frame, if anything. */
export function plainText(frame: Record<string, unknown>): string | undefined {
  switch (frame.type) {
    case "term":
      return String(frame.data);
    case "snapshot":
      return String(frame.screen);
    case "worker_connected":
      return "\r\n[worker connected]\r\n";
    case "worker_disconnected":
      return "\r\n[worker disconnected]\r\n";
  }
  return undefined;
}
