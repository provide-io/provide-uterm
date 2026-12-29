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
import { diagnosticCode } from "../telemetry/error-code.ts";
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

/**
 * Whether `one` is a sign-in of the same person as `other`, and ends later.
 *
 * The same person is one whom the same issuer knows by the same name. A sign-in
 * whose end is not known is not compared: it is of another kind.
 */
export const outlasts = (one: ServerPrincipal, other: ServerPrincipal): boolean =>
  identityOf(one) === identityOf(other) &&
  one.claims.iss === other.claims.iss &&
  one.signed_in_until !== undefined &&
  other.signed_in_until !== undefined &&
  one.signed_in_until > other.signed_in_until;

/**
 * Have the lease that `call` uses last as long as its sign-in, if that is a newer one of whoever has the lease.
 *
 * From then on it is held with all that came with `call`, which was let in to
 * drive the session: a link that came with the sign-in before counts no more.
 */
export function carryOver(app: AppServices, { params, principal, share }: RouteCall): void {
  const visit = leasesOf(app).get(params.hijack_id as string);
  if (visit?.sessionId !== params.worker_id || visit === undefined) {
    return;
  }
  if (outlasts(principal, visit.visitor.principal)) {
    visit.visitor = { principal, share };
    visitsOf(app).changed(visit);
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
      .catch((error: unknown) =>
        hub.logger.error({ error: diagnosticCode(error), worker_id: workerId }, "lease_end_failed"),
      )
      .finally(() => visits.close(visit));
  });
  const leases = leasesOf(app).set(hijackId, visit);
  visit.whenOver.push(() => leases.delete(hijackId));
  visits.open(visit);
  await visits.settle(visit);
  // Something may have changed while the lease was being taken.
  visits.changed(visit);
}
