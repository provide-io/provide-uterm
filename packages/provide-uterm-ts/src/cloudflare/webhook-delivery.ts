//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Sending a session's events to the webhooks that asked for them.
 *
 * Port of the delivery half of `provide.uterm.cloudflare.do._webhooks`.
 *
 * What is sent may be all that a terminal shows. So it goes to where it was
 * registered for and is not sent on from there, and a failure is logged
 * without what may be secret in the URL. It is tried once: an object cannot
 * keep a queue without staying awake for it.
 */

import { createHmac } from "node:crypto";
import { getLogger } from "@provide-io/telemetry";
import { compileBounded } from "../patterns/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import { leadsInside } from "./outbound.ts";
import { MAX_INFLIGHT_WEBHOOKS } from "./session-io.ts";
import type { SqliteStateStore } from "./store.ts";
import type { SessionEvent, WebhookRecord } from "./store-records.ts";
import { decryptSecret, type WebhookCryptoEnv } from "./webhook-crypto.ts";
import { wallNow } from "./workerd.ts";

/** How long the other end has to answer. */
export const WEBHOOK_TIMEOUT_MS = 10_000;

/** The longest pattern that a screen has to match. */
export const MAX_WEBHOOK_PATTERN_CHARS = 256;

/** Why nothing is sent to a URL, or nothing if it may be. */
export function webhookUrlProblem(url: string): string | undefined {
  const parsed = URL.parse(url);
  if (parsed === null) {
    return "url is not a valid URL";
  }
  if (parsed.protocol !== "https:") {
    return "url must use https";
  }
  return leadsInside(url) ? "url host is not allowed" : undefined;
}

/** Whether a webhook asked for an event. */
function wants({ event_types: types, pattern }: WebhookRecord, { type, data }: SessionEvent): boolean {
  if (Array.isArray(types) && !types.includes(type)) {
    return false;
  }
  if (type !== "snapshot" || !pattern) {
    return true;
  }
  try {
    const filter = compileBounded(String(pattern), MAX_WEBHOOK_PATTERN_CHARS);
    return filter.isAtTheBeginningOf(String((data as { screen: unknown }).screen));
  } catch (error) {
    // It may have been registered by an older Worker, which took others.
    getLogger("provide.uterm.cloudflare").warn({ error: diagnosticCode(error) }, "worker_webhook_pattern_rejected");
    return false;
  }
}

/**
 * Post a body, signed if there is a secret to sign it with.
 *
 * @returns Why it did not arrive, without what `fetch` says, which may quote
 *   the URL.
 */
export async function postWebhook(url: string, body: string, secret: string | undefined): Promise<string | undefined> {
  const signature = secret === undefined ? undefined : createHmac("sha256", secret).update(body).digest("hex");
  try {
    const response = await fetch(url, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        ...(signature === undefined ? {} : { "x-uterm-signature": `sha256=${signature}` }),
      },
      body,
      // Where it leads is not where it was registered for.
      redirect: "manual",
      signal: AbortSignal.timeout(WEBHOOK_TIMEOUT_MS),
    });
    await response.body?.cancel();
    return response.ok ? undefined : String(response.status);
  } catch (error) {
    return (error as Error).name;
  }
}

/** The deliveries of one session. */
export class WebhookDeliveries {
  readonly #env: WebhookCryptoEnv;
  readonly #store: SqliteStateStore;
  #inFlight = 0;

  constructor(env: WebhookCryptoEnv, store: SqliteStateStore) {
    this.#env = env;
    this.#store = store;
  }

  /**
   * Send an event to whoever asked for it.
   *
   * @returns Once it was sent, which nobody has to wait for. Of too many at a
   *   time the last ones are dropped.
   */
  async fire(sessionId: string, event: SessionEvent): Promise<void> {
    const webhooks = this.#store.loadWebhooks(sessionId).filter((webhook) => wants(webhook, event));
    if (webhooks.length === 0) {
      return;
    }
    if (this.#inFlight >= MAX_INFLIGHT_WEBHOOKS) {
      getLogger("provide.uterm.cloudflare").warn({}, "worker_webhook_backlog_full");
      return;
    }
    this.#inFlight += 1;
    try {
      for (const webhook of webhooks) {
        await this.#deliver(webhook, event);
      }
    } finally {
      this.#inFlight -= 1;
    }
  }

  async #deliver({ webhook_id, session_id, url, secret }: WebhookRecord, event: SessionEvent): Promise<void> {
    const body = JSON.stringify({ webhook_id, session_id, event, timestamp: wallNow() });
    // It may have been registered by the Python Worker, which lets more through.
    const problem =
      webhookUrlProblem(url) ??
      (await postWebhook(url, body, secret ? await decryptSecret(this.#env, String(secret)) : undefined));
    if (problem !== undefined) {
      getLogger("provide.uterm.cloudflare").warn({}, "worker_webhook_delivery_failed");
    }
  }
}
