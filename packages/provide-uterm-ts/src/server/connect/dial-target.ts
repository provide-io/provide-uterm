//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Opening a connection to where a session's connector says. */

import type { Socket } from "node:net";
import { assertConnectorTargetAllowed, dialFirst, dialTcp, type Resolver } from "../../egress/index.ts";

/** Where a session may not go. */
export interface TargetPolicy {
  /** Whether addresses that are not public are off limits, besides those that always are. */
  blockPrivate: boolean;
  /** Looks a name up. The platform unless a test says otherwise. */
  resolve?: Resolver;
}

/**
 * A connection to `host`, by the addresses that were judged.
 *
 * The name is not looked up a second time: the second answer would be one
 * nobody has judged.
 *
 * @throws {EgressBlockedError} When it is off limits, or a name nobody has.
 */
export async function dialTarget(host: string, port: number, timeoutS: number, policy: TargetPolicy): Promise<Socket> {
  const addresses = await assertConnectorTargetAllowed(host, policy);
  return dialFirst(addresses, (address) => dialTcp(address, port, timeoutS));
}
