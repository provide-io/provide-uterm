//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which console is dialled for whom, and where. */

import { PassThrough } from "node:stream";
import { describe, expect, it } from "vitest";
import { InMemoryGraphicalTargetRegistry, makeGraphicalTarget } from "../graphical/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { dialConsole } from "./index.ts";

const { vnc_upstream: CORPUS } = loadGolden<{
  vnc_upstream: {
    targets: { target_id: string; tenant_id: string; protocol: string; endpoint?: string }[];
    resolver: Record<string, string[]>;
    cases: { tenant: string | null; target_id: string | null; block_private: boolean; dialled: string | null }[];
  };
}>("security_connectors_golden.json");

const targets = new InMemoryGraphicalTargetRegistry();
for (const { target_id, tenant_id, protocol, endpoint } of CORPUS.targets) {
  targets.addStatic(
    makeGraphicalTarget({ targetId: target_id, tenantId: tenant_id, protocol, endpoint: endpoint ?? null }),
  );
}

describe("the console a browser is relayed to", () => {
  it("replays every row", () => expect(CORPUS.cases).toHaveLength(15));

  it.each(CORPUS.cases)("$target_id of $tenant (private blocked: $block_private)", async (row) => {
    let dialled: string | null = null;
    const connected = dialConsole(targets, row.tenant, row.target_id, {
      blockPrivate: row.block_private,
      resolve: async (host) => CORPUS.resolver[host] ?? [],
      connect: async (address, port) => {
        dialled = `${address}:${port}`;
        return new PassThrough();
      },
    });
    await (row.dialled === null ? expect(connected).rejects.toThrow() : connected);
    expect(dialled).toBe(row.dialled);
  });

  it.each([
    ["globex-public", "the caller has no such target"],
    ["acme-memory", "the target is no console on the network: memory"],
  ])("is refused with a reason for the operator: %s", async (targetId, reason) => {
    await expect(dialConsole(targets, "acme", targetId, { blockPrivate: false })).rejects.toThrow(reason);
  });
});
