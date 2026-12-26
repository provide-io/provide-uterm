//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which console is dialled for whom, and where. */

import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { InMemoryGraphicalTargetRegistry, makeGraphicalTarget } from "../graphical/index.ts";
import { loadGolden } from "../testing/golden.ts";
import { dialConsole } from "./index.ts";
import { rfbDialOf } from "./rfb-dial.ts";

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
    [null, "acme-public"],
    ["acme", null],
  ])("is none for tenant %s and target %s, and nobody is asked", async (tenant, target) => {
    const registry = { get: vi.fn() };
    const none = dialConsole(registry, tenant, target, { blockPrivate: false });
    await expect(none).rejects.toThrow("the caller has no such target");
    expect(registry.get).not.toHaveBeenCalled();
  });

  it("is dialled whichever way its protocol and its address are written", async () => {
    const connect = vi.fn(async () => new PassThrough());
    const target = makeGraphicalTarget({ protocol: " RFB ", endpoint: " RFB://127.0.0.1:5900 " });
    await dialConsole({ get: () => target }, "acme", "t", { blockPrivate: false, connect });
    expect(connect).toHaveBeenCalledExactlyOnceWith("127.0.0.1", 5900);
    expect(rfbDialOf(makeGraphicalTarget({ endpoint: " RFBS://h:1 " }))).toMatchObject({
      host: "h",
      port: 1,
      tls: true,
    });
  });

  it.each([
    ["globex-public", "the caller has no such target"],
    ["acme-memory", "the target is no console on the network: memory"],
  ])("is refused with a reason for the operator: %s", async (targetId, reason) => {
    await expect(dialConsole(targets, "acme", targetId, { blockPrivate: false })).rejects.toThrow(reason);
  });
});
