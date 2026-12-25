//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The console a person's browser is relayed to.
 *
 * Port of `make_vnc_upstream_factory` of the Python module
 * `provide.uterm.server.vnc_upstream`. Why there is none is for the operator to
 * know: whoever asked could otherwise probe the network with it.
 */

import type { Duplex } from "node:stream";
import { assertConnectorTargetAllowed, type Resolver } from "../egress/index.ts";
import { type InMemoryGraphicalTargetRegistry, PROTOCOL_RFB, scopeForTenant } from "../graphical/index.ts";
import { pyStrip } from "../pycompat/index.ts";
import { openRfb, type RfbDialOptions, rfbDialOf } from "./rfb-dial.ts";

/** How the console is reached. */
export interface ConsoleDialOptions extends RfbDialOptions {
  /** Refuse private and loopback addresses. Cloud metadata is refused either way. */
  blockPrivate: boolean;
  /** How its name is turned into addresses. The platform's unless a test says otherwise. */
  resolve?: Resolver;
}

/**
 * Connect to the console `targetId` of `tenantId`.
 *
 * @throws When the tenant has no such target, when it is no RFB console, when
 *   it is somewhere nothing may be reached, and when it does not answer.
 */
export async function dialConsole(
  targets: Pick<InMemoryGraphicalTargetRegistry, "get">,
  tenantId: string | null,
  targetId: string | null,
  options: ConsoleDialOptions,
): Promise<Duplex> {
  const scope = scopeForTenant(tenantId ?? "");
  // Another tenant's is as absent as one that never was.
  const target = scope && targets.get(scope, pyStrip(targetId ?? ""));
  if (!target) {
    throw new Error("the caller has no such target");
  }
  if (target.protocol !== PROTOCOL_RFB) {
    throw new Error(`the target is no RFB console: ${target.protocol}`);
  }
  const dial = rfbDialOf(target);
  const { blockPrivate, resolve, ...reach } = options;
  const addresses = await assertConnectorTargetAllowed(dial.host, {
    blockPrivate,
    ...(resolve === undefined ? {} : { resolve }),
  });
  return openRfb(addresses, dial, reach);
}
