//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The graphical targets of a configuration, which nobody changes.
 *
 * Port of `seed_graphical_targets` of the Python module
 * `provide.uterm.server.graphical_routes`. What is wrong with one stops the
 * server: a console somebody configured and nobody can reach is found out
 * about when it is needed.
 */

import { randomBytes } from "node:crypto";
import { pyStrip } from "../pycompat/index.ts";
import {
  GRAPHICAL_TARGET_ERROR_CODES,
  GraphicalTargetError,
  type InMemoryGraphicalTargetRegistry,
  MAX_DIMENSION,
  makeGraphicalTarget,
  PROTOCOL_MEMORY,
  PROTOCOL_RFB,
  SUPPORTED_PROTOCOLS,
} from "./targets.ts";

/** One `[[graphical_targets]]` of the configuration. */
export interface GraphicalTargetConfig {
  target_id: string;
  tenant_id: string;
  protocol: string;
  target_address: string;
  vm_name: string | null;
  name: string;
  enabled: boolean;
  width: number;
  height: number;
  config: Readonly<Record<string, unknown>>;
}

/** What one is that does not say. */
const DEFAULTS: GraphicalTargetConfig = {
  target_id: "",
  tenant_id: "",
  protocol: PROTOCOL_RFB,
  target_address: "",
  vm_name: null,
  name: "",
  enabled: true,
  width: 640,
  height: 480,
  config: {},
};

/** An address that asks for TLS. */
const OVER_TLS = "rfbs://";

/** An id nobody chose. */
export function newTargetId(): string {
  return `gt-${randomBytes(6).toString("hex")}`;
}

/** A side of a screen: what is none is the default, and what is too long the longest there is. */
const side = (pixels: number, fallback: number): number => (pixels > 0 ? Math.min(pixels, MAX_DIMENSION) : fallback);

function seed(registry: InMemoryGraphicalTargetRegistry, given: GraphicalTargetConfig): void {
  const protocol = pyStrip(given.protocol).toLowerCase() || PROTOCOL_RFB;
  const address = pyStrip(given.target_address);
  const refuse = (message: string): never => {
    throw new GraphicalTargetError(GRAPHICAL_TARGET_ERROR_CODES.INVALID, message);
  };
  if (!SUPPORTED_PROTOCOLS.has(protocol)) {
    refuse(`unsupported graphical target protocol: ${given.protocol}`);
  }
  if (protocol !== PROTOCOL_MEMORY && address === "") {
    refuse(`graphical target requires target_address for ${protocol} protocol: ${given.target_id}`);
  }
  const overTls = protocol === PROTOCOL_RFB && address.toLowerCase().startsWith(OVER_TLS);
  const targetId = pyStrip(given.target_id) || newTargetId();
  registry.addStatic(
    makeGraphicalTarget({
      targetId,
      tenantId: pyStrip(given.tenant_id),
      displayName: pyStrip(given.name) === "" ? targetId : given.name,
      protocol,
      endpoint: protocol === PROTOCOL_MEMORY ? null : overTls ? `rfb://${address.slice(OVER_TLS.length)}` : address,
      width: side(given.width, DEFAULTS.width),
      height: side(given.height, DEFAULTS.height),
      isSystem: true,
      isStatic: true,
      // What the target's own table says wins.
      config: {
        ...(given.vm_name ? { vm_name: given.vm_name } : {}),
        ...(overTls ? { tls: true } : {}),
        ...given.config,
      },
    }),
  );
}

/** Put the `targets` that are enabled into `registry`. */
export function seedGraphicalTargets(
  registry: InMemoryGraphicalTargetRegistry,
  targets: readonly Partial<GraphicalTargetConfig>[],
): void {
  for (const given of targets) {
    const target = { ...DEFAULTS, ...given };
    if (target.enabled) {
      seed(registry, target);
    }
  }
}
