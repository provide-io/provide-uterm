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

import { identityOf } from "../auth/tenancy.ts";
import type { HijackSession } from "../hub/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { type AppServices, perApp, type RouteCall } from "./feature.ts";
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

/** The visit that each lease is, by the id of the lease. */
const leasesOf = perApp(() => new Map<string, Visit>());

/** Whether two callers are one person, whom an issuer of sign-ins knows by one name. */
const isSamePerson = (one: ServerPrincipal, other: ServerPrincipal): boolean =>
  identityOf(one) === identityOf(other) && one.claims.iss === other.claims.iss;

/**
 * Have a lease last as long as the sign-in of `call`, if that is a newer one of whoever took it.
 *
 * Another person's never does that, though they may use the lease.
 */
export function carryOver(app: AppServices, { principal, share }: RouteCall, hijackId: string): void {
  const visit = leasesOf(app).get(hijackId);
  if (visit === undefined || !isSamePerson(principal, visit.visitor.principal)) {
    return;
  }
  const { signed_in_until: until = Number.POSITIVE_INFINITY } = visit.visitor.principal;
  if ((principal.signed_in_until ?? 0) > until) {
    visit.visitor = { principal, share };
  }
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
  const leases = leasesOf(app).set(hijackId, visit);
  visit.whenOver.push(() => leases.delete(hijackId));
  visits.open(visit);
  await visits.settle(visit);
  // Something may have changed while the lease was being taken.
  visits.changed(visit);
}
