//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What happened in a session, for whoever may see it.
 *
 * Port of the event handlers of
 * `provide.uterm.cloudflare.api.http_routes._session`.
 */

import { pyInt } from "../pycompat/index.ts";
import type { Session } from "./session.ts";

/** How many events one answer holds: how many if nobody says, and how many at most. */
const PAGE = { fallback: 100, max: 500 } as const;

/**
 * How much of events is read for one answer, in characters.
 *
 * An event may be as long as a message. The object has 128 MiB for everything.
 */
export const MAX_EVENT_PAGE_CHARS = 8 * 1024 * 1024;

/** A count that a caller asks for, within what is allowed. */
export function count(value: string | null, { fallback, max }: { fallback: number; max: number }): number {
  return Math.min(max, Math.max(1, pyInt(value) ?? fallback));
}

/** The events after the one a caller saw last. */
export function eventPage({ state }: Session, query: URLSearchParams): Record<string, unknown> {
  const { store, workerId } = state;
  const afterSeq = pyInt(query.get("after_seq")) ?? 0;
  const limit = count(query.get("limit"), PAGE);
  const events = store.listEventsSince(workerId, afterSeq, limit, MAX_EVENT_PAGE_CHARS);
  const latestSeq = store.currentEventSeq(workerId);
  return {
    after_seq: afterSeq,
    latest_seq: latestSeq,
    min_event_seq: store.minEventSeq(workerId),
    has_more: events.length >= limit || (events.at(-1)?.seq ?? latestSeq) < latestSeq,
    events,
  };
}
