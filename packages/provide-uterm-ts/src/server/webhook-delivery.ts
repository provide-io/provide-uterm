//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Taking the events of a session to the endpoint somebody registered for them.
 *
 * Port of the delivery half of the Python module `provide.uterm.server.webhooks`.
 * The destination is judged again for every event, against
 * `conformance/EGRESS_GUARD.md`, and only the addresses that were judged are
 * dialled.
 */

import { setTimeout as sleep } from "node:timers/promises";
import {
  displayUrl,
  type EgressRoute,
  type Resolver,
  WEBHOOK_DELIVERY_BLOCKED_TOTAL,
  webhookDeliveryRoute,
} from "../egress/index.ts";
import type { OutboundPost } from "../egress/send.ts";
import { buildWebhookSignature } from "../serverauth/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";
import type { EventSubscription } from "./event-subscription.ts";

/** How long to wait after each attempt that failed, in seconds. One more follows the last. */
const RETRY_DELAYS_S = [0.5, 1, 2];

/** How long one attempt may take, in seconds. */
const ATTEMPT_TIMEOUT_S = 5;

/** How many refusals in a row end a webhook: its destination will not become allowed again. */
const MAX_BLOCKED = 3;

/** How long one wait for an event lasts. Another follows. */
const WAIT_MS = 3_600_000;

type Item = Record<string, unknown>;

/** Where one webhook's events go. */
export interface WebhookTarget {
  webhookId: string;
  sessionId: string;
  url: string;
  /** Signs what is sent. */
  secret?: string | undefined;
}

/** What every delivery works with. */
export interface CourierOptions {
  /** The effective permission to deliver to this machine. */
  allowLoopbackDestinations: boolean;
  /** `security.egress_proxy_url`. */
  egressProxyUrl?: string | undefined;
  /** Whether a session can be reached through a tunnel share just now. */
  isShared(sessionId: string): boolean;
  onMetric(name: string): void;
  /** Wall clock in seconds. */
  now(): number;
  logger: Logger;
  resolve?: Resolver | undefined;
  dial?: OutboundPost["dial"];
  ca?: string | undefined;
  /** Waits so many seconds, unless `signal` ends it. */
  pause?: ((seconds: number, signal: AbortSignal) => Promise<unknown>) | undefined;
}

const pauseFor = (seconds: number, signal: AbortSignal) => sleep(seconds * 1000, undefined, { signal });

/** Delivers events. */
export class Courier {
  readonly #options: CourierOptions;

  constructor(options: CourierOptions) {
    this.#options = options;
  }

  /**
   * Deliver what `events` brings, one after the other, until `signal` ends it.
   * What comes meanwhile waits in the subscription, which is bounded.
   *
   * @returns Only when the destination was refused too often.
   * @throws When `signal` ended it.
   */
  async run(target: WebhookTarget, events: EventSubscription, signal: AbortSignal): Promise<void> {
    const { logger, onMetric } = this.#options;
    let blocked = 0;
    while (blocked < MAX_BLOCKED) {
      const event = await this.#next(target, events);
      signal.throwIfAborted();
      if (event !== undefined) {
        blocked = (await this.#deliver(target, event, signal)) ? 0 : blocked + 1;
        signal.throwIfAborted();
      }
    }
    onMetric("webhook_auto_unregistered_total");
    logger.error({ ...said(target), reason: "ssrf_guard_threshold", count: blocked }, "webhook_auto_unregistered");
  }

  /** The next event as whoever registered the webhook may see it, or nothing for now. */
  async #next(target: WebhookTarget, events: EventSubscription): Promise<Item | undefined> {
    try {
      const next = await events.next(WAIT_MS);
      return typeof next === "string" ? undefined : next.event;
    } catch (error) {
      // What must be hidden is not known, so nothing is sent.
      this.#options.logger.warn({ ...said(target), error: diagnosticCode(error) }, "webhook_output_policy_failed");
      return undefined;
    }
  }

  /** Whether the destination may be used. What became of the event is not told. */
  async #deliver(target: WebhookTarget, event: Item, signal: AbortSignal): Promise<boolean> {
    const { allowLoopbackDestinations, egressProxyUrl, isShared, logger, now, onMetric, resolve } = this.#options;
    let reason: string | undefined;
    const route = await webhookDeliveryRoute(target.url, {
      allowLoopbackDestinations,
      egressProxyUrl,
      // Asked for when the addresses are known, which takes time.
      get tunnelShared() {
        return isShared(target.sessionId);
      },
      resolve,
      onMetric: (name) => {
        reason = name;
        onMetric(name);
      },
    });
    if (route === undefined) {
      const unsafe = reason === WEBHOOK_DELIVERY_BLOCKED_TOTAL;
      logger.warn(
        { ...said(target), reason: unsafe ? "unsafe_destination" : "loopback_destination_while_tunnel_shared" },
        "webhook_delivery_blocked",
      );
      // A share ends by itself, and says nothing against the destination.
      return !unsafe;
    }
    const timestamp = now();
    const { webhookId, sessionId, secret } = target;
    const body = JSON.stringify({ webhook_id: webhookId, session_id: sessionId, event, timestamp });
    await this.#send(target, route, { body, headers: headersFor(body, String(timestamp), secret) }, signal);
    return true;
  }

  /** POST until it is taken, or give up. */
  async #send(
    target: WebhookTarget,
    route: EgressRoute,
    message: Pick<OutboundPost, "body" | "headers">,
    signal: AbortSignal,
  ): Promise<void> {
    const { ca, dial, logger, onMetric, pause = pauseFor } = this.#options;
    const { postAlongRoute } = await import("../egress/send.ts");
    const post = {
      ...message,
      url: target.url,
      route,
      timeoutS: ATTEMPT_TIMEOUT_S,
      statusOnly: true,
      dial,
      ca,
      signal,
    };
    for (const [index, delay] of [...RETRY_DELAYS_S, undefined].entries()) {
      const attempt = index + 1;
      try {
        const { status } = await postAlongRoute(post);
        if (status >= 200 && status < 300) {
          return;
        }
        onMetric("webhook_delivery_failed_total");
        logger.warn({ ...said(target), status, attempt }, "webhook_delivery_failed");
      } catch (error) {
        signal.throwIfAborted();
        logger.warn({ ...said(target), error: diagnosticCode(error), attempt }, "webhook_delivery_error");
      }
      if (delay !== undefined) {
        await pause(delay, signal);
      }
    }
    onMetric("webhook_delivery_giving_up_total");
    logger.error(said(target), "webhook_delivery_giving_up");
  }
}

/** What the log calls a webhook: never by the credentials in its URL. */
function said({ webhookId, url }: WebhookTarget): Item {
  return { webhook_id: webhookId, url: displayUrl(url) };
}

function headersFor(body: string, timestamp: string, secret: string | undefined): Record<string, string> {
  return {
    "Content-Type": "application/json",
    ...(secret
      ? {
          "X-Uterm-Timestamp": timestamp,
          "X-Uterm-Signature": buildWebhookSignature(secret, Buffer.from(body), timestamp),
        }
      : {}),
  };
}
