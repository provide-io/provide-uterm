//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the holder of a lease reads through it: the screen, and what happened.
 *
 * Port of `_hijack_snapshot` and `_hijack_events` of the Python module
 * `provide.uterm.server.bridge.routes.rest`. Holding a lease grants input, not
 * a way around the output policy.
 */

import { extractPromptId, type HijackSession } from "../hub/index.ts";
import type { Reader } from "./output-policy.ts";
import { type QueryReader, validationFailure } from "./query-params.ts";
import { INVALID_LEASE_ERROR } from "./rest-input.ts";
import type { SessionHub } from "./session-hub.ts";

/** One read through a lease. */
interface LeaseRead {
  hub: SessionHub;
  workerId: string;
  hijackId: string;
  query: QueryReader;
  reader: Reader;
}

type Read = (read: LeaseRead) => Promise<Response>;

/** The lease a read goes through, or the refusal: for what it asks, and then for what it names. */
async function leaseFor({ hub, workerId, hijackId, query }: LeaseRead): Promise<HijackSession | Response> {
  if (query.errors.length > 0) {
    return validationFailure(query.errors);
  }
  const held = await hub.lease.getRestSession(workerId, hijackId);
  return held ?? Response.json({ error: INVALID_LEASE_ERROR }, { status: 404 });
}

async function snapshot(read: LeaseRead): Promise<Response> {
  const { hub, workerId, hijackId, query, reader } = read;
  const waitMs = query.int("wait_ms", 1500, { ge: 50, le: 10_000 });
  const held = await leaseFor(read);
  if (held instanceof Response) {
    return held;
  }
  const { lastServedEventSeq: afterEventSeq = 0 } = held;
  const screen = await hub.polling.waitForSnapshot(workerId, waitMs, { afterEventSeq });
  if (typeof screen?.event_seq === "number") {
    held.lastServedEventSeq = screen.event_seq;
  }
  const shown = screen && (await hub.screenFor(workerId, screen, reader));
  // Re-read the expiry: a concurrent heartbeat may have extended it while the
  // poll above was waiting, and answering with the stale one would tell the
  // holder their lease is shorter than it is.
  const expires = await hub.lease.getFreshExpiry(workerId, hijackId, held.leaseExpiresAt);
  return Response.json({
    ok: true,
    worker_id: workerId,
    hijack_id: hijackId,
    snapshot: shown ?? null,
    prompt_id: extractPromptId(shown) ?? null,
    lease_expires_at: hub.monoToWall(expires),
  });
}

async function events(read: LeaseRead): Promise<Response> {
  const { hub, workerId, hijackId, query, reader } = read;
  const afterSeq = query.int("after_seq", 0, { ge: 0 });
  const limit = query.int("limit", 200, { ge: 1, le: 2000 });
  const held = await leaseFor(read);
  if (held instanceof Response) {
    return held;
  }
  const { rows, latestSeq, minEventSeq, freshExpires } = await hub.lease.getEventsData(
    workerId,
    hijackId,
    held,
    afterSeq,
    limit,
    { ws: reader, role: undefined },
  );
  return Response.json({
    ok: true,
    worker_id: workerId,
    hijack_id: hijackId,
    after_seq: afterSeq,
    latest_seq: latestSeq,
    min_event_seq: minEventSeq,
    has_more: rows.length >= limit,
    events: rows,
    lease_expires_at: hub.monoToWall(freshExpires),
  });
}

/** The reads, by their verb. */
export const LEASE_READS: ReadonlyMap<string, Read> = new Map([
  ["snapshot", snapshot],
  ["events", events],
]);
