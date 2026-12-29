//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who is at an SSH gateway: how many there may be, and from where. */

import { ipAddress, ipToString, ipv4Mapped } from "../pycompat/ipaddress.ts";

/** How many there may be. */
export interface DoorwayLimits {
  /** Connections of one place that have not logged in yet. */
  waitingPerPlace: number;
  /** Connections in all. */
  connections: number;
}

/** The address of a peer in the one form a pass takes: no zone, no IPv4 address in IPv6. */
export function peerAddress(remote: string | undefined): string | undefined {
  const address = remote === undefined ? undefined : ipAddress(remote.replace(/%.*/, ""));
  return address && ipToString(ipv4Mapped(address) ?? address);
}

/** One place has one IPv4 address, but a whole /64 of IPv6. */
function placeOf(address: string): string {
  const { packed } = ipAddress(address) as { packed: Uint8Array };
  return Buffer.from(packed.subarray(0, 8)).toString("hex");
}

/** One connection's claim on its room. */
export interface Room {
  /** It has logged in. */
  loggedIn(): void;
  /** It has gone. */
  leave(): void;
}

/** Counts who is at the gateway. */
export class Doorway {
  readonly #limits: DoorwayLimits;
  readonly #waiting = new Map<string, number>();
  #connections = 0;

  constructor(limits: DoorwayLimits) {
    this.#limits = limits;
  }

  /** Room for a connection from `address`, or nothing if there is none. Nobody without one comes in. */
  come(address: string | undefined): Room | undefined {
    if (address === undefined) {
      return undefined;
    }
    const place = placeOf(address);
    const waiting = this.#waiting.get(place) ?? 0;
    if (this.#connections >= this.#limits.connections || waiting >= this.#limits.waitingPerPlace) {
      return undefined;
    }
    this.#connections += 1;
    this.#waiting.set(place, waiting + 1);
    let isWaiting = true;
    const loggedIn = () => {
      if (isWaiting) {
        isWaiting = false;
        this.#waitsNoMore(place);
      }
    };
    return {
      loggedIn,
      leave: () => {
        this.#connections -= 1;
        loggedIn();
      },
    };
  }

  /** How many places something is remembered of. */
  get places(): number {
    return this.#waiting.size;
  }

  #waitsNoMore(place: string): void {
    const waiting = (this.#waiting.get(place) as number) - 1;
    if (waiting === 0) {
      // Nothing is kept of who is gone.
      this.#waiting.delete(place);
    } else {
      this.#waiting.set(place, waiting);
    }
  }
}
