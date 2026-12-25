//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The routes that say what a session shows and what happened in it.
 *
 * Port of the read half of `provide.uterm.server.routes.sessions`.
 */

import { type AppServices, type RouteCall, type ServerFeature, sharedRoute } from "./feature.ts";
import { readableSession } from "./session-access.ts";

/**
 * Annotate a snapshot with how old it is and where it came from.
 *
 * Ports `SessionRegistry._stamp_snapshot_freshness` from the Python reference.
 * A snapshot carries a `ts` and nothing else about its provenance, so a client
 * polling this endpoint sees a screen with no way to tell "the terminal is
 * idle" from "the worker stopped answering an hour ago" — both render as the
 * same unchanging screen.
 */
export function stampSnapshotFreshness(snapshot: Record<string, unknown>): Record<string, unknown> {
  const ts = snapshot.ts;
  // `> 0` rejects the absent-timestamp default of 0, which is not 1970 but "not
  // set" — dating it would report every such snapshot as decades stale.
  // Number.isFinite also rejects NaN/Infinity, which JSON can carry in.
  const usable = typeof ts === "number" && Number.isFinite(ts) && ts > 0;
  snapshot.snapshot_age_ms = usable
    ? // Clamped at zero: clock skew between the worker and this process must
      // not produce a negative age, which says nothing and would sail past any
      // staleness threshold a consumer compares against.
      Math.max(0, Math.round(Date.now() - (ts as number) * 1000))
    : null;
  snapshot.snapshot_source = "cache";
  snapshot.snapshot_requested = false;
  return snapshot;
}

async function snapshot(app: AppServices, call: RouteCall): Promise<Response> {
  const session = readableSession(app, call);
  if (session instanceof Response) {
    return session;
  }
  // A session whose worker has never sent a screen answers `null` with a
  // 200, not a 404: the session exists and has nothing to show yet, which
  // is a different thing from a session that does not exist.
  const latest = await app.hub.getLastSnapshot(session.session_id);
  return Response.json(latest === undefined ? null : stampSnapshotFreshness(latest));
}

export const SESSION_OUTPUT: ServerFeature = {
  routes: [sharedRoute("sessions.snapshot", snapshot)],
};
