//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Opening a socket to an address the egress guard has checked. */

import { connect, type Socket } from "node:net";

/**
 * Connect to one address, or reject.
 *
 * `address` is an IP address, never a name where names are judged: it would be
 * resolved again here, and the second answer is one nobody checked. `over` ends
 * the connection, also one that is still being made.
 */
export function dialTcp(address: string, port: number, timeoutS: number, over?: AbortSignal): Promise<Socket> {
  return new Promise((resolve, reject) => {
    const socket = connect({ host: address, port, ...(over && { signal: over }) });
    socket.setTimeout(timeoutS * 1000, () => {
      socket.destroy(new Error("timed out connecting"));
    });
    socket.once("error", reject);
    socket.once("connect", () => {
      socket.setTimeout(0);
      socket.off("error", reject);
      resolve(socket);
    });
  });
}

/**
 * What `attempt` makes of the first of `addresses` that accepts, in order.
 *
 * @throws What the last of them was refused with.
 */
export async function dialFirst<T>(addresses: readonly string[], attempt: (address: string) => Promise<T>): Promise<T> {
  let refused: unknown = new Error("no address to dial");
  for (const address of addresses) {
    try {
      return await attempt(address);
    } catch (error) {
      refused = error;
    }
  }
  throw refused;
}
