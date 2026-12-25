//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Where a VNC relay may be connected to.
 *
 * This port has the relay but nothing that dials for it, so the recorded
 * answers are held at the library: the caller's own tenant's target, then the
 * egress guard, then an address that guard checked.
 */

import { describe, expect, it } from "vitest";
import { assertConnectorTargetAllowed } from "../egress/index.ts";
import { loadGolden } from "../testing/golden.ts";
import {
  InMemoryGraphicalTargetRegistry,
  makeGraphicalTarget,
  PROTOCOL_RFB,
  parseRfbEndpoint,
  scopeForTenant,
} from "./index.ts";

const { vnc_upstream: golden } = loadGolden<{
  vnc_upstream: {
    resolver: Record<string, string[]>;
    targets: { target_id: string; tenant_id: string; protocol: string; endpoint?: string }[];
    cases: { tenant: string | null; target_id: string | null; block_private: boolean; dialled: string | null }[];
  };
}>("security_connectors_golden.json");

/** The address to dial, or nothing where the caller may reach none. */
async function upstream(tenant: string | null, targetId: string | null, blockPrivate: boolean): Promise<string | null> {
  const registry = new InMemoryGraphicalTargetRegistry();
  for (const { target_id, tenant_id, protocol, endpoint } of golden.targets) {
    registry.addStatic(
      makeGraphicalTarget({ targetId: target_id, tenantId: tenant_id, protocol, endpoint: endpoint ?? null }),
    );
  }
  const scope = scopeForTenant(tenant ?? "");
  const target = scope === null ? null : registry.get(scope, targetId ?? "");
  if (target?.protocol !== PROTOCOL_RFB) {
    return null;
  }
  const [host, port] = parseRfbEndpoint(target.endpoint);
  const resolve = async (name: string): Promise<string[]> => golden.resolver[name] as string[];
  const checked = await assertConnectorTargetAllowed(host, { blockPrivate, resolve }).catch(() => []);
  return checked[0] === undefined ? null : `${checked[0]}:${port}`;
}

describe("the console a VNC relay is connected to", () => {
  it("replays every row", () => expect(golden.cases).toHaveLength(15));

  it.each(golden.cases)(
    "is $dialled for $target_id asked by $tenant (private blocked: $block_private)",
    async (row) => {
      expect(await upstream(row.tenant, row.target_id, row.block_private)).toBe(row.dialled);
    },
  );
});
