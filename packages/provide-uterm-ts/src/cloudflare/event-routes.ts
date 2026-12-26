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

import { pyStr } from "../pycompat/index.ts";
import { jsonResponse } from "./http.ts";
import { intOr } from "./numbers.ts";
import { seenFromOutside } from "./outsiders.ts";
import { type Caller, requireFilter, requirePart, type SessionHandler, type SessionRequest } from "./session-access.ts";
import { routeSse } from "./sse.ts";
import type { SessionEvent } from "./store-records.ts";

/** How many events one answer holds: how many if nobody says, and how many at most. */
const PAGE = { fallback: 100, max: 500 } as const;
const WATCH = { fallback: 50, max: 200 } as const;
const RECORDING = { fallback: 200, max: 500 } as const;

/** The longest pattern to choose events by. The hosted server's own limit. */
const MAX_WATCH_PATTERN_CHARS = 200;

/**
 * How much of events is read for one answer, in characters.
 *
 * An event may be as long as a message. The object has 128 MiB for everything.
 */
export const MAX_EVENT_PAGE_CHARS = 8 * 1024 * 1024;

/** A count that a caller asks for, within what is allowed. */
function count(value: string | null, { fallback, max }: { fallback: number; max: number }): number {
  return intOr(fallback, value, { min: 1, max });
}

/** An event as a caller may see it, or nothing if it is not for them. */
function asSeenBy({ outsider }: Caller, event: SessionEvent): SessionEvent | undefined {
  if (!outsider) {
    return event;
  }
  const data = seenFromOutside(event.type, event.data as object);
  return data && ({ ...event, data } as SessionEvent);
}

/** The next events after one that are for a caller. None is the end. */
function eventsAfter({ session, caller }: SessionRequest, afterSeq: number, limit: number): SessionEvent[] {
  const { store, workerId } = session.state;
  let seq = afterSeq;
  for (;;) {
    const page = store.listEventsSince(workerId, seq, limit, MAX_EVENT_PAGE_CHARS);
    const seen = page.map((event) => asSeenBy(caller, event)).filter((event) => event !== undefined);
    if (seen.length > 0 || page.length === 0) {
      return seen;
    }
    seq = (page.at(-1) as SessionEvent).seq;
  }
}

/** The events after the one a caller saw last. */
export function eventPage(asked: SessionRequest, query: URLSearchParams): Record<string, unknown> {
  const { store, workerId } = asked.session.state;
  const afterSeq = intOr(0, query.get("after_seq"));
  const limit = count(query.get("limit"), PAGE);
  const events = eventsAfter(asked, afterSeq, limit);
  const latestSeq = store.currentEventSeq(workerId);
  return {
    after_seq: afterSeq,
    latest_seq: latestSeq,
    min_event_seq: store.minEventSeq(workerId),
    has_more: events.length >= limit || (events.at(-1)?.seq ?? latestSeq) < latestSeq,
    events,
  };
}

/** What happened. */
export const events: SessionHandler = async (asked) =>
  jsonResponse({ session_id: asked.session.state.workerId, ...eventPage(asked, asked.url.searchParams) });

/** The text on the screen that an event is about, as far as it is looked at. */
const screenOf = ({ data }: SessionEvent): string => pyStr((data as { screen?: unknown }).screen ?? "");

/** The newest events of the kinds and with the text on the screen that a caller asks for, oldest of them first. */
export const watchEvents: SessionHandler = async ({ session, caller, url: { searchParams: query } }) => {
  const { store, workerId } = session.state;
  const pattern = query.get("pattern") ?? "";
  const filter = requireFilter(pattern, MAX_WATCH_PATTERN_CHARS);
  const types = new Set((query.get("event_types") ?? "").split(",").filter((type) => type !== ""));
  const most = count(query.get("max_events"), WATCH);
  const found: SessionEvent[] = [];
  let left = MAX_EVENT_PAGE_CHARS;
  for (const { size, ...stored } of store.newestEvents(workerId, MAX_EVENT_PAGE_CHARS)) {
    const event = asSeenBy(caller, stored);
    if (
      event === undefined ||
      (types.size > 0 && !types.has(event.type)) ||
      !filter.isAtTheBeginningOf(screenOf(event))
    ) {
      continue;
    }
    left -= size;
    if ((found.length > 0 && left < 0) || found.push(event) === most) {
      break;
    }
  }
  // An object that waited would be kept awake, so nobody waits here.
  return jsonResponse({ events: found.reverse(), dropped_count: 0, timed_out: false });
};

/** The next events, for a browser that comes back for more by itself. */
export const streamEvents: SessionHandler = async (asked) => {
  const { workerId } = asked.session.state;
  const store = { listEventsSince: (_id: string, seq: number, limit: number) => eventsAfter(asked, seq, limit) };
  return await routeSse({ workerId, store }, asked.request, asked.url.href, workerId);
};

/** What there is of a recording, which is the same events. */
export const recording: SessionHandler = async ({ session, caller }) => {
  requirePart(caller);
  const { store, workerId } = session.state;
  const entries = store.countEvents(workerId);
  return jsonResponse({ session_id: workerId, enabled: true, entry_count: entries, exists: entries > 0 });
};

/** The last entries of a recording, or those from an offset on. */
export const recordingEntries: SessionHandler = async ({ session, caller, url: { searchParams: query } }) => {
  requirePart(caller);
  const { store, workerId } = session.state;
  const offset = query.get("offset");
  const type = query.get("event");
  const entries = store.listRecordingEntries(workerId, {
    limit: count(query.get("limit"), RECORDING),
    maxChars: MAX_EVENT_PAGE_CHARS,
    ...(offset ? { offset: intOr(0, offset) } : {}),
    ...(type ? { event: type } : {}),
  });
  return jsonResponse(entries);
};

/** An event as a line of a recording. */
const line = ({ ts, type, data }: SessionEvent): string => `${JSON.stringify({ ts, event: type, data })}\n`;

/** What a file is called, in a header, which has room for ASCII only. */
const fileName = (name: string): string =>
  /^\p{ASCII}*$/u.test(name) ? `filename="${name}"` : `filename*=UTF-8''${encodeURIComponent(name)}`;

/** A recording from its beginning to where it is now, read as fast as it is taken. */
export const downloadRecording: SessionHandler = async ({ session, caller }) => {
  requirePart(caller);
  const { store, workerId } = session.state;
  const end = store.currentEventSeq(workerId);
  const encoder = new TextEncoder();
  let seq = 0;
  const lines = new ReadableStream<Uint8Array>({
    pull(controller) {
      const page = store.listEventsSince(workerId, seq, PAGE.max, MAX_EVENT_PAGE_CHARS);
      const rest = page.filter((event) => event.seq <= end);
      if (rest.length === 0) {
        controller.close();
        return;
      }
      seq = (rest.at(-1) as SessionEvent).seq;
      controller.enqueue(encoder.encode(rest.map(line).join("")));
    },
  });
  return new Response(lines, {
    headers: {
      "Content-Type": "application/x-ndjson",
      "Content-Disposition": `attachment; ${fileName(`${workerId}.jsonl`)}`,
    },
  });
};
