//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The consoles an operator writes down, as `_config_to_definition` of the reference reads them. */

import { describe, expect, it } from "vitest";
import {
  type GraphicalTarget,
  type GraphicalTargetConfig,
  InMemoryGraphicalTargetRegistry,
  seedGraphicalTargets,
  systemScope,
} from "./index.ts";

function seeded(...given: Partial<GraphicalTargetConfig>[]): GraphicalTarget[] {
  const registry = new InMemoryGraphicalTargetRegistry();
  const plain = { target_id: "t", tenant_id: "acme", protocol: "memory" };
  seedGraphicalTargets(
    registry,
    given.map((one) => ({ ...plain, ...one })),
  );
  return registry.list(systemScope());
}

describe("a configured target", () => {
  it.each<[Partial<GraphicalTargetConfig>, Partial<GraphicalTarget>]>([
    [{}, { targetId: "t", tenantId: "acme", displayName: "t", protocol: "memory", endpoint: null, config: {} }],
    [{}, { isStatic: true, isSystem: true, width: 640, height: 480 }],
    [
      { target_id: " t ", tenant_id: " acme " },
      { targetId: "t", tenantId: "acme" },
    ],
    [{ name: "Lab" }, { displayName: "Lab" }],
    [{ name: "  " }, { displayName: "t" }],
    [
      { width: 0, height: -1 },
      { width: 640, height: 480 },
    ],
    [
      { width: 9000, height: 8192 },
      { width: 8192, height: 8192 },
    ],
    // An address is not looked at when nothing is dialled.
    [{ target_address: "no address" }, { endpoint: null }],
    [
      { protocol: " RFB ", target_address: " console:5900 " },
      { protocol: "rfb", endpoint: "console:5900" },
    ],
    [
      { protocol: "", target_address: "rfb://console:5900" },
      { protocol: "rfb", endpoint: "console:5900", config: {} },
    ],
    [
      { protocol: "rfb", target_address: "RFBS://console:5900" },
      { protocol: "rfb", endpoint: "console:5900", config: { tls: true } },
    ],
    [{ protocol: "rfb", target_address: "rfbs://c:1", config: { tls: false } }, { config: { tls: false } }],
    [
      { protocol: "litevirt", target_address: "virt:9443", vm_name: "vm1" },
      { protocol: "litevirt", endpoint: "virt:9443", config: { vm_name: "vm1" } },
    ],
    [{ vm_name: "vm1", config: { vm_name: "vm2" } }, { config: { vm_name: "vm2" } }],
    [{ vm_name: "" }, { config: {} }],
  ])("%j", (given, read) => {
    expect(seeded(given)).toEqual([expect.objectContaining(read)]);
  });

  it("has an id when nobody gave it one", () => {
    expect(seeded({ target_id: " " })[0]?.targetId).toMatch(/^gt-[0-9a-f]{12}$/);
  });

  it("is an RFB console when it does not say", () => {
    const registry = new InMemoryGraphicalTargetRegistry();
    seedGraphicalTargets(registry, [{ target_id: "t", target_address: "console:5900" }]);
    expect(registry.list(systemScope())).toMatchObject([{ protocol: "rfb", tenantId: "", endpoint: "console:5900" }]);
  });

  it("is left out when it is not enabled, whatever it says", () => {
    expect(seeded({ enabled: false, protocol: "none" })).toEqual([]);
  });

  it.each<[Partial<GraphicalTargetConfig>[], string]>([
    [[{ protocol: "Spice" }], "unsupported graphical target protocol: Spice"],
    [[{ protocol: "rfb", target_address: " " }], "graphical target requires target_address for rfb protocol: t"],
    [[{ protocol: "litevirt" }], "graphical target requires target_address for litevirt protocol: t"],
    [[{ protocol: "rfb", target_address: "console" }], "invalid endpoint; expected host:port or rfb://host:port"],
    [[{ target_id: "a b" }], "target_id must be a safe identifier"],
    [[{}, {}], "duplicate graphical target_id"],
  ])("that is none is refused: %j", (given, message) => {
    expect(() => seeded(...given)).toThrow(message);
  });
});
