//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What goes on beside a terminal connection for as long as it is open.
 *
 * A lease that has run out is noticed by whoever is connected to its worker, so
 * each connection looks once a second.
 */

import { diagnosticCode } from "../../telemetry/error-code.ts";
import type { SessionHub } from "../session-hub.ts";

/** How often leases are looked at, in seconds. */
export const LEASE_CLEANUP_INTERVAL_S = 1;

/** Look after the leases of a worker until what is returned is called. */
export function watchLeases(hub: SessionHub, workerId: string): () => void {
  let looking = false;
  const timer = setInterval(() => {
    // One at a time: a worker that is slow to take a resume must not have them pile up.
    if (looking) {
      return;
    }
    looking = true;
    hub.lease
      .cleanupExpired(workerId)
      .catch((error: unknown) =>
        hub.logger.warn({ worker_id: workerId, error: diagnosticCode(error) }, "hijack_cleanup_failed"),
      )
      .finally(() => {
        looking = false;
      });
  }, LEASE_CLEANUP_INTERVAL_S * 1000);
  return () => clearInterval(timer);
}
