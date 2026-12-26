//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * One guard for everything that stays open, and for requests that wait.
 *
 * Port of the Python module `provide.uterm.server.app.open_doors`. A route or a
 * socket that names a `door` is held by it, and a handler needs no guard of its
 * own: a socket is closed under it, the request that it answers is aborted, and
 * an event stream says why it ends.
 */

import { type AppServices, perApp, type RouteCall, refusal, type ServerFeature } from "./feature.ts";
import { tunnelsOf } from "./tunnels.ts";
import { CHANGED, type Door, type End, LINK_ENDED, SIGNED_OUT, Visit, Visits } from "./withdrawal.ts";
import { SessionJudge } from "./withdrawal-judge.ts";
import type { SocketHandler } from "./ws/connection.ts";

/** What is open in an application. */
export const visitsOf = perApp((app) => {
  const { hub, registry, apiKeys, allowAdhocBrowserObservers } = app;
  const judge = new SessionJudge({
    authorization: hub.authorization,
    definition: (sessionId) => registry.definition(sessionId),
    linkGoodUntil: (...link) => tunnelsOf(app).goodUntil(...link),
    isAgents: (...agent) => tunnelsOf(app).isAgents(...agent),
    keyGoodUntil: (keyId) => apiKeys.goodUntil(keyId),
    allowAdhocObservers: allowAdhocBrowserObservers === true,
    now: () => app.clock(),
  });
  return new Visits(judge, hub.logger);
});

/** Somebody at the door of the session that their path names. */
export function visitAt(door: Door, { params, principal, share }: Pick<RouteCall, "params" | "principal" | "share">) {
  return new Visit((params.session_id ?? params.worker_id) as string, door, { principal, share });
}

/** The conversation of `visit`, which is closed when that ends. */
export function guardedSocket(app: AppServices, visit: Visit, handler: SocketHandler): SocketHandler {
  const visits = visitsOf(app);
  return async (connection, gone) => {
    // Closed, it is read no more, and the handler gives back what it held.
    visit.whenEnded.push(({ code, reason }) => connection.close(code, reason));
    visits.open(visit);
    try {
      await handler(connection, gone);
    } catch (error) {
      // One that is closed in the middle of something cannot go on with it.
      if (visit.end === undefined) {
        throw error;
      }
    } finally {
      visits.close(visit);
    }
  };
}

/** What an event stream says that ends, by the code that a socket is closed with. */
const LAST_EVENTS: Readonly<Record<number, string>> = {
  [LINK_ENDED.code]: "viewer_access_revoked",
  [CHANGED.code]: "access_changed",
  [SIGNED_OUT.code]: "sign_in_ended",
};

/** What an event stream says before it stops. */
function lastEvent({ code, reason }: End): Uint8Array {
  const type = LAST_EVENTS[code];
  return new TextEncoder().encode(`data: ${JSON.stringify({ type, reason })}\n\n`);
}

/** `events` until `visit` ends, which is the last thing they say. */
function endingWith(visit: Visit, events: ReadableStream<Uint8Array>, close: () => void): ReadableStream<Uint8Array> {
  const reader = events.getReader();
  const stop = () => void reader.cancel().catch(() => undefined);
  visit.whenEnded.push(stop);
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        const { done, value } = await reader.read();
        if (visit.end === undefined && !done) {
          controller.enqueue(value);
          return;
        }
      } catch (error) {
        close();
        throw error;
      }
      if (visit.end !== undefined) {
        controller.enqueue(lastEvent(visit.end));
      }
      controller.close();
      close();
    },
    cancel() {
      close();
      stop();
    },
  });
}

/**
 * What `answer` makes of `request`, unless `visit` ends before.
 *
 * The answer is held until it is there, and looked at once more: whoever was
 * let in has waited since, and may no longer be.
 */
export async function guardedAnswer(
  app: AppServices,
  visit: Visit,
  request: Request,
  answer: (request: Request) => Promise<Response>,
): Promise<Response> {
  const visits = visitsOf(app);
  const close = () => visits.close(visit);
  const left = new AbortController();
  const ended = new Promise<void>((resolve) => visit.whenEnded.push(() => resolve()));
  visits.open(visit);
  visits.lookAgainInTime(visit);
  let goesOn = false;
  try {
    const signal = AbortSignal.any([request.signal, left.signal]);
    const answered = answer(new Request(request, { signal }));
    // Nobody hears of what becomes of an answer that is not waited for.
    answered.catch(() => undefined);
    const response = await Promise.race([answered, ended]);
    if (response?.ok === true) {
      await visits.settle(visit);
    }
    if (visit.end !== undefined) {
      left.abort();
      await response?.body?.cancel();
      return refusal(visit.end.status, visit.end.detail);
    }
    const there = response as Response;
    goesOn = there.headers.get("content-type")?.startsWith("text/event-stream") === true;
    return goesOn ? new Response(endingWith(visit, there.body as ReadableStream<Uint8Array>, close), there) : there;
  } finally {
    if (!goesOn) {
      close();
    }
  }
}

export const OPEN_DOORS: ServerFeature = {
  install(app) {
    const visits = visitsOf(app);
    const changed = (sessionId: string) => visits.sessionChanged(sessionId);
    app.sessions.onCreated.push((sessionId) => visits.sessionCreated(sessionId));
    app.sessions.onChanged.push(changed);
    const tunnels = tunnelsOf(app);
    tunnels.onChanged.push(changed);
    tunnels.hasAgent = (sessionId) => visits.of(sessionId).some(({ door }) => door === "agent");
  },
  services: [
    (app) => async () => {
      visitsOf(app).closeAll();
    },
  ],
};
