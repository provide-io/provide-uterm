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

import { pyInt, pyStr } from "../pycompat/index.ts";
import { compileFilter } from "./guards.ts";
import { jsonResponse } from "./http.ts";
import type { Session } from "./session.ts";
import { Refusal, type SessionHandler } from "./session-access.ts";
import { routeSse } from "./sse.ts";
import type { SessionEvent } from "./store.ts";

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

/** What happened. */
export const events: SessionHandler = async ({ session, url }) =>
  jsonResponse({ session_id: session.state.workerId, ...eventPage(session, url.searchParams) });

/** The first events there are, of the kinds and with the text that a caller asks for. */
export const watchEvents: SessionHandler = async ({ session, url: { searchParams: query } }) => {
  const { store, workerId } = session.state;
  const pattern = query.get("pattern") ?? "";
  const filter = compileFilter(pattern, MAX_WATCH_PATTERN_CHARS);
  if (filter === undefined) {
    throw new Refusal(422, "invalid pattern");
  }
  const types = new Set((query.get("event_types") ?? "").split(",").filter((type) => type !== ""));
  const found = store
    .listEventsSince(workerId, 0, count(query.get("max_events"), WATCH), MAX_EVENT_PAGE_CHARS)
    .filter((event) => (types.size === 0 || types.has(event.type)) && filter.test(pyStr(event)));
  // An object that waited would be kept awake, so nobody waits here.
  return jsonResponse({ events: found, dropped_count: 0, timed_out: false });
};

/** The next events, for a browser that comes back for more by itself. */
export const streamEvents: SessionHandler = async ({ session, request, url }) => {
  const { store, workerId } = session.state;
  const bounded = {
    listEventsSince: (id: string, seq: number, limit: number) =>
      store.listEventsSince(id, seq, limit, MAX_EVENT_PAGE_CHARS),
  };
  return await routeSse({ workerId, store: bounded }, request, url.href, workerId);
};

/** What there is of a recording, which is the same events. */
export const recording: SessionHandler = async ({ session }) => {
  const { store, workerId } = session.state;
  const entries = store.countEvents(workerId);
  return jsonResponse({ session_id: workerId, enabled: true, entry_count: entries, exists: entries > 0 });
};

/** The last entries of a recording, or those from an offset on. */
export const recordingEntries: SessionHandler = async ({ session, url: { searchParams: query } }) => {
  const { store, workerId } = session.state;
  const offset = query.get("offset");
  const type = query.get("event");
  const entries = store.listRecordingEntries(workerId, {
    limit: count(query.get("limit"), RECORDING),
    maxChars: MAX_EVENT_PAGE_CHARS,
    ...(offset ? { offset: pyInt(offset) ?? 0 } : {}),
    ...(type ? { event: type } : {}),
  });
  return jsonResponse(entries);
};

/** An event as a line of a recording. */
const line = ({ ts, type, data }: SessionEvent): string => `${JSON.stringify({ ts, event: type, data })}\n`;

/** A recording from its beginning to where it is now, read as fast as it is taken. */
export const downloadRecording: SessionHandler = async ({ session }) => {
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
      "Content-Disposition": `attachment; filename="${workerId}.jsonl"`,
    },
  });
};
