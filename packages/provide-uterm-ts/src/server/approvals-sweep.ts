//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Commands that wait for approval do not wait for ever. */

import { every } from "./background.ts";
import type { ServerFeature } from "./feature.ts";

/** How often approvals nobody decided are timed out, in seconds. */
const APPROVAL_SWEEP_INTERVAL_S = 30;

export const APPROVALS_SWEEP: ServerFeature = {
  services: [every("approvals", APPROVAL_SWEEP_INTERVAL_S, ({ hub }) => hub.approvals.cleanupExpired())],
};
