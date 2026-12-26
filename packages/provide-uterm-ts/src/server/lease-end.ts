//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The end of a hijack lease that was taken over HTTP: by whoever releases it, or
 * with the right to it.
 *
 * Port of the Python module `provide.uterm.server.bridge.routes.lease_end`.
 */

import type { HijackSession } from "../hub/index.ts";
import type { AppServices, RouteCall } from "./feature.ts";
import { visitsOf } from "./open-doors.ts";
import type { SessionHub } from "./session-hub.ts";
import { Visit } from "./withdrawal.ts";

/**
 * Take a lease back and let the worker go on, unless somebody else holds it.
 *
 * @returns False if it had ended.
 */
export async function endLease(
  hub: SessionHub,
  workerId: string,
  { hijackId, owner }: Pick<HijackSession, "hijackId" | "owner">,
): Promise<boolean> {
  const { ok, shouldResume } = await hub.lease.releaseRest(workerId, hijackId);
  if (!ok) {
    return false;
  }
  // Re-checked: a concurrent acquire may have taken the worker between the
  // release above and the resume below, and resuming then would unpause a
  // session somebody else is now driving.
  if (shouldResume && !(await hub.lease.stillHijacked(workerId))) {
    await hub.sendWorker(workerId, { type: "control", action: "resume", owner, lease_s: 0, ts: hub.wallNow() });
  }
  // Always, whether or not a resume frame went out: this lease is gone either
  // way, and a subscriber left believing otherwise refuses the next acquire.
  hub.store.notifyHijackChanged(workerId, { enabled: false });
  hub.store.metric("hijack_releases_total");
  await hub.appendEvent(workerId, "hijack_released", { hijack_id: hijackId, owner });
  await hub.router.broadcastHijackState(workerId);
  await hub.pruneIfIdle(workerId);
  return true;
}

/** Have a lease end when whoever took it with `call` may no longer drive the session. */
export async function endWithTheRight(
  app: AppServices,
  { principal, share }: Pick<RouteCall, "principal" | "share">,
  workerId: string,
  hijackId: string,
): Promise<void> {
  const { hub } = app;
  const visits = visitsOf(app);
  for (const other of visits.of(workerId)) {
    if (other.isGone()) {
      visits.close(other);
    }
  }
  const visit = new Visit(workerId, "lease", { principal, share });
  visit.isGone = () => hub.liveLease(workerId, hijackId) === undefined;
  visit.whenEnded.push(() => {
    const lease = hub.liveLease(workerId, hijackId);
    const over = lease === undefined ? Promise.resolve(false) : endLease(hub, workerId, lease);
    over
      .catch((error: unknown) => hub.logger.error({ error, worker_id: workerId }, "lease_end_failed"))
      .finally(() => visits.close(visit));
  });
  visits.open(visit);
  await visits.settle(visit);
  // Something may have changed while the lease was being taken.
  visits.changed(visit);
}
