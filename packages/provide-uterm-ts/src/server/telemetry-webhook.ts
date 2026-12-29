//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Tells an external service what happens to sessions.
 *
 * Port of `WebhookTelemetrySink` of `provide.uterm.server.bridge.hub.ext`.
 * Reporting an event only queues it, so a service that is slow or gone holds
 * nothing up: what it does not take is lost.
 */

import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";
import type { ServerFeature } from "./feature.ts";
import { postSigned, type SignedBody, signedBody, type WebhookEndpoint } from "./webhook-question.ts";

/** Most events waiting to be delivered; further ones are lost. */
const MAX_QUEUED_EVENTS = 1024;

/** One thing that happened. */
export interface TelemetryEvent {
  event_type: string;
  worker_id: string;
  principal: string | null;
  role: string | null;
  metadata: Readonly<Record<string, unknown>>;
  /** Wall-clock seconds. */
  timestamp: number;
}

/** Where events go. */
export interface TelemetrySink {
  /** Take an event. Neither waits nor throws. */
  emit(event: TelemetryEvent): void;
  /** Wait until what was reported is delivered or lost, which is not for long. */
  drain(): Promise<void>;
}

/** Posts one event after the other, signed, in the order they happened. */
export class TelemetryWebhook implements TelemetrySink {
  readonly #service: WebhookEndpoint;
  readonly #logger: Logger;
  readonly #queue: SignedBody[] = [];
  #isBehind = false;
  #delivery: Promise<void> | undefined;
  #hangUp = new AbortController();

  constructor(service: WebhookEndpoint, logger: Logger) {
    this.#service = service;
    this.#logger = logger;
  }

  emit(event: TelemetryEvent): void {
    if (this.#queue.length >= MAX_QUEUED_EVENTS) {
      // Said once each time it falls behind, not for every event.
      if (!this.#isBehind) {
        this.#logger.warn({ reason: "webhook_is_behind" }, "telemetry_events_dropped");
      }
      this.#isBehind = true;
      return;
    }
    this.#isBehind = false;
    this.#queue.push(signedBody(this.#service, event));
    this.#delivery ??= this.#deliver();
  }

  async #deliver(): Promise<void> {
    const service = { ...this.#service, signal: this.#hangUp.signal };
    for (let next = this.#queue.shift(); next !== undefined; next = this.#queue.shift()) {
      try {
        await postSigned(service, next, { statusOnly: true });
      } catch (error) {
        this.#logger.debug({ error: diagnosticCode(error) }, "telemetry_webhook_failed");
      }
    }
    this.#delivery = undefined;
  }

  async drain(): Promise<void> {
    const timer = setTimeout(() => {
      this.#logger.warn({ undelivered: this.#queue.length + 1 }, "telemetry_webhook_drain_timed_out");
      this.#queue.length = 0;
      this.#hangUp.abort();
      this.#hangUp = new AbortController();
    }, this.#service.timeoutS * 1000);
    await this.#delivery;
    clearTimeout(timer);
  }
}

export const TELEMETRY_WEBHOOK: ServerFeature = {
  // The last events are of the conversations that ended with the server.
  services: [
    ({ hub }) =>
      () =>
        hub.telemetry?.drain() ?? Promise.resolve(),
  ],
};
