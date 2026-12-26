//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { ControlPlaneError } from "./errors.ts";
import { MemoryControlPlane } from "./memory.ts";
import { SqliteControlPlane } from "./sqlite.ts";
import { CONTROL_PLANE_DEFAULTS, type ControlPlane, type ControlPlaneConfig } from "./types.ts";

/**
 * Build the backend a configuration asks for. Nothing is opened yet.
 *
 * An unknown backend is a refusal rather than a fallback: a deployment that
 * asked for a durable store must not silently get a volatile one.
 *
 * @throws {ControlPlaneError} On a backend nothing implements.
 */
export function bootstrapControlPlane(config: ControlPlaneConfig = {}): ControlPlane {
  const backend = config.backend ?? CONTROL_PLANE_DEFAULTS.backend;
  if (backend === "memory") {
    return new MemoryControlPlane(config);
  }
  if (backend === "sqlite") {
    return new SqliteControlPlane(config);
  }
  throw new ControlPlaneError(`unsupported control-plane backend: ${backend}`);
}
