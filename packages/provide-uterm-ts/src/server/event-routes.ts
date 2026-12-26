//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What happens in a session: the events so far, the next ones, and all of them
 * as they come.
 *
 * Port of `events` and `watch_events` of the Python module
 * `provide.uterm.server.routes.sessions` and of `routes.sse`.
 */

import type { PatternError } from "../patterns/index.ts";
import {
  type Awaited,
  compileWatchPattern,
  type EventFilter,
  EventSubscription,
  type TooManyWatchersError,
} from "./event-subscription.ts";
import { type AppServices, type RouteCall, refusal, type ServerFeature, sharedRoute } from "./feature.ts";
import { QueryReader, validationFailure } from "./query-params.ts";
import { readableSession, readerOf, type SessionReader } from "./session-access.ts";

/** How long a stream is silent before it says that it is still there, in milliseconds. */
export const HEARTBEAT_MS = 15_000;

/** What a stream sends besides events. */
const HEARTBEAT = { type: "heartbeat" };
const WORKER_DISCONNECTED = { type: "worker_disconnected" };

/** The subscription a request asks for, on behalf of its caller, or the refusal. */
function subscribed(
  app: AppServices,
  reader: SessionReader,
  sessionId: string,
  types: readonly string[] | undefined,
  pattern: string | undefined,
): { events: EventSubscription; finish: () => void } | Response {
  const filter: EventFilter = { types: types && new Set(types) };
  if (pattern !== undefined) {
    try {
      filter.pattern = compileWatchPattern(pattern);
    } catch (error) {
      return refusal(422, `invalid pattern: ${(error as PatternError).message}`);
    }
  }
  const letGo = app.streams.open(reader.principal);
  if (letGo === undefined) {
    return refusal(429, "too many open event streams");
  }
  try {
    const events = new EventSubscription(app.hub, sessionId, reader, filter);
    const finish = () => {
      events.close();
      letGo();
    };
    return { events, finish };
  } catch (error) {
    letGo();
    return refusal(429, (error as TooManyWatchersError).message);
  }
}

/** `GET /api/sessions/{session_id}/events`: the newest events, oldest first. */
async function recent(app: AppServices, call: RouteCall): Promise<Response> {
  const query = new QueryReader(call.url.searchParams);
  const limit = query.int("limit", 100, { ge: 1, le: 500 });
  if (query.errors.length > 0) {
    return validationFailure(query.errors);
  }
  const session = await readableSession(app, call);
  if (session instanceof Response) {
    return session;
  }
  return Response.json(await app.hub.recentEvents(session.session_id, limit, await readerOf(app, call, session)));
}

/** `GET /api/sessions/{session_id}/events/watch`: the next events, as many as come in the time given. */
async function watch(app: AppServices, call: RouteCall): Promise<Response> {
  const query = new QueryReader(call.url.searchParams);
  const timeoutMs = query.int("timeout_ms", 5000, { ge: 100, le: 30_000 });
  const types = query.text("event_types", 500)?.split(",");
  const pattern = query.text("pattern", 200);
  const maxEvents = query.int("max_events", 50, { ge: 1, le: 200 });
  if (query.errors.length > 0) {
    return validationFailure(query.errors);
  }
  const session = await readableSession(app, call);
  if (session instanceof Response) {
    return session;
  }
  const { session_id: sessionId } = session;
  const subscription = subscribed(app, await readerOf(app, call, session), sessionId, types, pattern);
  if (subscription instanceof Response) {
    return subscription;
  }
  const { events, finish } = subscription;
  // Nobody waits for an answer whose caller has gone, or may not have it.
  const { signal } = call.request;
  const leave = () => events.close();
  signal.addEventListener("abort", leave);
  try {
    const collected: Record<string, unknown>[] = [];
    const until = performance.now() + timeoutMs;
    let next: Awaited | undefined;
    while (collected.length < maxEvents) {
      next = await events.next(until - performance.now());
      if (typeof next === "string") {
        break;
      }
      collected.push(next.event);
    }
    return Response.json({ events: collected, dropped_count: events.dropped, timed_out: next === "timed out" });
  } finally {
    signal.removeEventListener("abort", leave);
    finish();
  }
}

/** `GET /api/sessions/{session_id}/events/stream`: every event, as Server-Sent Events. */
async function stream(app: AppServices, call: RouteCall): Promise<Response> {
  const query = new QueryReader(call.url.searchParams);
  const types = query
    .text("event_types", 500)
    ?.split(",")
    .map((type) => type.trim())
    .filter((type) => type !== "");
  const pattern = query.text("pattern", 200);
  if (query.errors.length > 0) {
    return validationFailure(query.errors);
  }
  const session = await readableSession(app, call);
  if (session instanceof Response) {
    return session;
  }
  const subscription = subscribed(app, await readerOf(app, call, session), session.session_id, types, pattern);
  if (subscription instanceof Response) {
    return subscription;
  }
  return new Response(serverSentEvents(subscription.events, subscription.finish), {
    headers: {
      "Content-Type": "text/event-stream; charset=utf-8",
      "Cache-Control": "no-cache",
      "X-Accel-Buffering": "no",
    },
  });
}

/** What `events` brings, until the worker goes or the reader does. */
function serverSentEvents(events: EventSubscription, finish: () => void): ReadableStream<Uint8Array> {
  const encoder = new TextEncoder();
  const line = (item: Record<string, unknown>) => encoder.encode(`data: ${JSON.stringify(item)}\n\n`);
  let left = false;
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      let next: Awaited;
      try {
        next = await events.next(HEARTBEAT_MS);
      } catch (error) {
        // Nobody can say what must be hidden, so nothing more is shown.
        finish();
        throw error;
      }
      if (left) {
        return;
      }
      if (typeof next !== "string") {
        controller.enqueue(line(next.event));
        return;
      }
      if (next === "timed out") {
        controller.enqueue(line(HEARTBEAT));
        return;
      }
      finish();
      controller.enqueue(line(WORKER_DISCONNECTED));
      controller.close();
    },
    cancel() {
      left = true;
      finish();
    },
  });
}

export const SESSION_EVENTS: ServerFeature = {
  routes: [
    sharedRoute("sessions.events", recent),
    sharedRoute("sessions.events_watch", watch, "reader"),
    sharedRoute("sessions.events_stream", stream, "reader"),
  ],
};
