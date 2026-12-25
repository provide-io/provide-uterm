//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Which addresses a console is reached at, and whose lease reads and drives it. */

import { createServer } from "node:net";
import { describe, expect, it } from "vitest";
import { InMemoryGraphicalTargetRegistry, makeGraphicalTarget } from "../graphical/index.ts";
import { loadGolden } from "../testing/golden.ts";
import {
  type GuiDeps,
  type GuiRequest,
  type GuiWorkerState,
  guiAttach,
  guiClick,
  guiDrag,
  guiKey,
  guiScreenshot,
  guiType,
  MemoryGraphicalSession,
} from "./index.ts";

const golden = loadGolden<{
  vnc_upstream: {
    resolver: Record<string, string[]>;
    targets: { target_id: string; tenant_id: string; protocol: string; endpoint?: string }[];
  };
  gui_attach: { target_id: string; block_private: boolean; status: number; dialled: string[] }[];
  gui_lease: { acquired_by: string | null; caller: string | null; status: Record<string, number> }[];
}>("security_connectors_golden.json");

const WORKER = "w1";
const HIJACK = "h1";

function deps(overrides: Partial<GuiDeps> = {}): GuiDeps {
  const workers = new Map<string, GuiWorkerState>();
  const targets = new InMemoryGraphicalTargetRegistry();
  for (const { target_id, tenant_id, protocol, endpoint } of golden.vnc_upstream.targets) {
    targets.addStatic(
      makeGraphicalTarget({ targetId: target_id, tenantId: tenant_id, protocol, endpoint: endpoint ?? null }),
    );
  }
  return {
    hub: {
      registry: { get: (id) => workers.get(id), put: (id, state) => void workers.set(id, state) },
      getRestSession: async () => ({ leaseExpiresAt: 0, acquiredBy: null }),
    },
    authz: { hasCapability: async () => true },
    targets,
    resolve: async (host) => golden.vnc_upstream.resolver[host] ?? [],
    ...overrides,
  };
}

function attach(targetId: string): GuiRequest {
  return { principal: { tenantId: "acme", subjectId: "alice" }, body: { target_id: targetId } };
}

describe("the addresses a console is dialled at", () => {
  it("replays every row", () => expect(golden.gui_attach).toHaveLength(9));

  it.each(golden.gui_attach)("$target_id (private blocked: $block_private)", async (row) => {
    const dialled: string[] = [];
    const answer = await guiAttach(
      deps({
        blockPrivateConnectorTargets: row.block_private,
        dialRfb: async (address, port) => {
          dialled.push(`${address}:${port}`);
          throw new Error("refused");
        },
      }),
      attach(row.target_id),
      WORKER,
    );
    expect({ status: answer.status, dialled }).toEqual({ status: row.status, dialled: row.dialled });
  });

  it("tries no other address once one has accepted", async () => {
    // What answers there and is no console is still what answered.
    const server = createServer((socket) => {
      socket.on("error", () => {});
      socket.end("HTTP/1.1 200 OK\r\n\r\n");
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const { port } = server.address() as { port: number };
    let accepted = 0;
    server.on("connection", () => {
      accepted += 1;
    });
    const target = makeGraphicalTarget({ targetId: "t", tenantId: "acme", protocol: "rfb", endpoint: `two:${port}` });

    const answer = await guiAttach(
      deps({ targets: { get: () => target }, resolve: async () => ["127.0.0.1", "127.0.0.1"] }),
      attach("t"),
      WORKER,
    );
    await new Promise((resolve) => server.close(resolve));

    expect([answer.status, accepted]).toEqual([502, 1]);
  });
});

describe("whose lease a console is reached through", () => {
  const routes = { screenshot: guiScreenshot, click: guiClick, type: guiType, key: guiKey, drag: guiDrag };

  it("replays every row", () => expect(golden.gui_lease).toHaveLength(4));

  it.each(golden.gui_lease)("taken by $acquired_by, used by $caller", async (row) => {
    const served = deps({
      hub: {
        registry: { get: () => ({ graphicalSession: new MemoryGraphicalSession(2, 2) }), put: () => {} },
        getRestSession: async () => ({ leaseExpiresAt: 0, acquiredBy: row.acquired_by }),
      },
    });
    const request: GuiRequest = { principal: row.caller === null ? null : { subjectId: row.caller }, body: {} };
    const status: Record<string, number> = {};
    for (const [name, route] of Object.entries(routes)) {
      status[name] = (await route(served, request, WORKER, HIJACK)).status;
    }
    expect(status).toEqual(row.status);
  });
});
