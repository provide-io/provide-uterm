//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The webhooks of sessions: who is told what happens in one, over HTTP.
 *
 * Port of the Python modules `provide.uterm.server.routes.webhooks` and
 * `provide.uterm.server.webhooks`. A webhook is its session's. It goes with it,
 * and the next session of that name has none.
 */

import { randomUUID } from "node:crypto";
import { displayUrl, validateWebhookUrl } from "../egress/index.ts";
import type { PatternError } from "../patterns/index.ts";
import { getLogger } from "../telemetry/index.ts";
import { compileWatchPattern, EventSubscription, type TooManyWatchersError } from "./event-subscription.ts";
import {
  type AppServices,
  perApp,
  type RouteCall,
  refusal,
  type ServerFeature,
  settingsOf,
  sharedRoute,
} from "./feature.ts";
import type { Reader } from "./output-policy.ts";
import { jsonObject } from "./request-body.ts";
import { changeableSession } from "./session-access.ts";
import type { SessionDefinition } from "./session-status.ts";
import { Courier, type CourierOptions } from "./webhook-delivery.ts";

/** What it takes to read or change the webhooks of a session. Reading too: their URLs name endpoints of its owner. */
const CAPABILITY = "session.control.update";

/** What somebody asks to be told, and where. */
export interface WebhookRequest {
  url: string;
  /** Only events of these types. All of them when not given. */
  eventTypes?: readonly string[] | undefined;
  /** Only events whose screen this occurs in. */
  pattern?: string | undefined;
  secret?: string | undefined;
}

/** A webhook as a caller is told of it: without the credentials in its URL. */
export interface ShownWebhook {
  webhook_id: string;
  session_id: string;
  url: string;
  event_types: readonly string[] | null;
  pattern: string | null;
}

/** A webhook, and what ends it. */
interface Registered {
  shown: ShownWebhook;
  /** Ends its deliveries, and resolves when nothing more is sent. */
  end(): Promise<void>;
}

/** The webhooks of one server's sessions, each delivered to on its own. */
export class SessionWebhooks {
  readonly #app: AppServices;
  readonly #courier: Courier;
  readonly #webhooks = new Map<string, Registered>();

  constructor(app: AppServices, options: Pick<CourierOptions, "resolve" | "dial" | "ca" | "pause"> = {}) {
    this.#app = app;
    this.#courier = new Courier({
      ...options,
      allowLoopbackDestinations: app.allowLoopbackDestinations === true,
      egressProxyUrl: egressProxyUrl(app),
      isShared: (sessionId) => isShared(app, sessionId),
      onMetric: (name) => app.hub.store.metric(name),
      now: app.clock,
      logger: app.logger ?? getLogger("provide.uterm.server.webhooks"),
    });
  }

  /**
   * Deliver what happens in a session from now on, as `reader` may see it.
   *
   * @throws {TooManyWatchersError} When the session is watched by as many as may.
   */
  register(sessionId: string, { url, eventTypes, pattern, secret }: WebhookRequest, reader: Reader): ShownWebhook {
    const events = new EventSubscription(this.#app.hub, sessionId, reader, {
      types: eventTypes && new Set(eventTypes),
      pattern: pattern === undefined ? undefined : compileWatchPattern(pattern),
      everyWorker: true,
    });
    const webhookId = randomUUID().replaceAll("-", "");
    const ending = new AbortController();
    const running = this.#courier
      .run({ webhookId, sessionId, url, secret }, events, ending.signal)
      .catch(() => undefined)
      .finally(() => {
        events.close();
        this.#webhooks.delete(webhookId);
      });
    const shown = {
      webhook_id: webhookId,
      session_id: sessionId,
      url: displayUrl(url),
      event_types: eventTypes ?? null,
      pattern: pattern ?? null,
    };
    this.#webhooks.set(webhookId, {
      shown,
      end: () => {
        ending.abort();
        events.close();
        return running;
      },
    });
    return shown;
  }

  /** The webhooks of a session, oldest first. */
  list(sessionId: string): ShownWebhook[] {
    return [...this.#webhooks.values()].map(({ shown }) => shown).filter((one) => one.session_id === sessionId);
  }

  /** End one webhook of a session. False when it has none of that id. */
  async unregister(sessionId: string, webhookId: string): Promise<boolean> {
    const webhook = this.#webhooks.get(webhookId);
    if (webhook?.shown.session_id !== sessionId) {
      return false;
    }
    this.#webhooks.delete(webhookId);
    await webhook.end();
    return true;
  }

  /** End the webhooks of a session that is no more. They reported to whoever had it. */
  forgetSession(sessionId: string): void {
    for (const { webhook_id: webhookId } of this.list(sessionId)) {
      void this.unregister(sessionId, webhookId);
    }
  }

  /** End all of them. Nothing is sent once this resolves. */
  async shutdown(): Promise<void> {
    await Promise.all([...this.#webhooks.values()].map((webhook) => webhook.end()));
  }
}

function egressProxyUrl(app: AppServices): string | undefined {
  return settingsOf<{ egress_proxy_url: string | null }>(app, "security").egress_proxy_url ?? undefined;
}

/** Whether a tunnel share of a session is live. One that ends now has ended, and one without a usable end has not. */
function isShared({ shareEnds, clock }: AppServices, sessionId: string): boolean {
  return shareEnds.some((endOf) => {
    const end = endOf(sessionId);
    return end !== undefined && !(clock() >= end);
  });
}

/** The webhooks of an application. */
export const webhooksOf = perApp((app) => new SessionWebhooks(app));

/** The webhook a request asks for, or the refusal. */
async function requested(app: AppServices, call: RouteCall): Promise<WebhookRequest | Response> {
  const body = await jsonObject(call.request);
  if (body instanceof Response) {
    return body;
  }
  const { url, event_types: eventTypes = null, pattern = null, secret = null } = body;
  if (typeof url !== "string" || url === "") {
    return refusal(422, "url is required");
  }
  try {
    await validateWebhookUrl(url, {
      allowLoopbackDestinations: app.allowLoopbackDestinations,
      egressProxyUrl: egressProxyUrl(app),
    });
  } catch (error) {
    return refusal(422, (error as Error).message);
  }
  if (eventTypes !== null && !Array.isArray(eventTypes)) {
    return refusal(422, "event_types must be a list");
  }
  // One that names no type would never be called, and what is no text is no type.
  if (eventTypes?.length === 0) {
    return refusal(422, "event_types must not be empty");
  }
  if (eventTypes?.some((type) => typeof type !== "string")) {
    return refusal(422, "event_types must be a list of strings");
  }
  if (pattern !== null) {
    if (typeof pattern !== "string") {
      return refusal(422, "webhook pattern must be a string");
    }
    try {
      compileWatchPattern(pattern);
    } catch (error) {
      return refusal(422, `invalid pattern: ${(error as PatternError).message}`);
    }
  }
  if (typeof (secret ?? "") !== "string") {
    return refusal(422, "secret must be a string");
  }
  return {
    url,
    eventTypes: eventTypes === null ? undefined : [...new Set(eventTypes as string[])],
    pattern: pattern ?? undefined,
    secret: (secret as string | null) ?? undefined,
  };
}

/** `POST /api/sessions/{session_id}/webhooks`. */
async function register(app: AppServices, call: RouteCall): Promise<Response> {
  const session = await changeableSession(app, call, CAPABILITY);
  if (session instanceof Response) {
    return session;
  }
  const { session_id: sessionId } = session;
  const life = app.registry.life(sessionId);
  const request = await requested(app, call);
  if (request instanceof Response) {
    return request;
  }
  // Looking the address up takes time, in which the session may have gone, or
  // changed hands, or another one may have taken its id.
  if (app.registry.life(sessionId) !== life) {
    return refusal(404, `unknown session: ${sessionId}`);
  }
  const now = await changeableSession(app, call, CAPABILITY);
  if (now instanceof Response) {
    return now;
  }
  try {
    return Response.json(webhooksOf(app).register(sessionId, request, call));
  } catch (error) {
    return refusal(429, (error as TooManyWatchersError).message);
  }
}

/** One route about a session its caller may change. */
const ofSession =
  (answer: (app: AppServices, session: SessionDefinition, call: RouteCall) => Promise<Response>) =>
  async (app: AppServices, call: RouteCall): Promise<Response> => {
    const session = await changeableSession(app, call, CAPABILITY);
    return session instanceof Response ? session : answer(app, session, call);
  };

export const SESSION_WEBHOOKS: ServerFeature = {
  routes: [
    sharedRoute("sessions.webhooks.create", register),
    sharedRoute(
      "sessions.webhooks.list",
      ofSession(async (app, { session_id: sessionId }) => Response.json({ webhooks: webhooksOf(app).list(sessionId) })),
    ),
    sharedRoute(
      "sessions.webhooks.delete",
      ofSession(async (app, { session_id: sessionId }, { params }) => {
        const webhookId = params.webhook_id as string;
        return (await webhooksOf(app).unregister(sessionId, webhookId))
          ? Response.json({ ok: true, webhook_id: webhookId })
          : refusal(404, `unknown webhook: ${webhookId}`);
      }),
    ),
  ],
  services: [(app) => () => webhooksOf(app).shutdown()],
  install(app) {
    app.sessions.onRemoved.push((sessionId) => webhooksOf(app).forgetSession(sessionId));
  },
};
