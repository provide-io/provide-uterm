//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Which role of a caller a policy is told.
 *
 * Port of `_map_roles` of `provide.uterm.server.bridge.hub.store`. It changes
 * what a policy judges by, and nothing that a caller may do here.
 */

import { pyTruthy } from "../connectors/overlay.ts";
import type { BrowserRole } from "../hub/index.ts";
import { highestRole } from "./authorization.ts";

/** As much of a caller as this reads. */
export interface RoleHolder {
  roles: ReadonlySet<string>;
  claims?: Readonly<Record<string, unknown>> | undefined;
}

/** The strongest role a caller has anywhere, or without `delegated` the one its token's own claims assert. */
export function policyRole({ roles, claims = {} }: RoleHolder, delegated: boolean): BrowserRole {
  if (delegated) {
    return highestRole({ roles });
  }
  if (pyTruthy(claims.admin) || pyTruthy(claims.is_admin)) {
    return "admin";
  }
  return pyTruthy(claims.operator) ? "operator" : "viewer";
}
