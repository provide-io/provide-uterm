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
import { displayUrl } from "../egress/display-url.ts";
import { addressesInHost, classifyEgressAddress } from "../egress/egress.ts";
import { compileBounded, type PatternError } from "../patterns/index.ts";
import { type IpAddress, ipAddress } from "../pycompat/index.ts";
import { MAX_INFLIGHT_WEBHOOKS } from "./session-io.ts";
import type { SqliteStateStore } from "./store.ts";
import type { SessionEvent, WebhookRecord } from "./store-records.ts";
import { decryptSecret, type WebhookCryptoEnv } from "./webhook-crypto.ts";
import { wallNow } from "./workerd.ts";

/** How long the other end has to answer. */
export const WEBHOOK_TIMEOUT_MS = 10_000;

/** The longest pattern that a screen has to match. */
export const MAX_WEBHOOK_PATTERN_CHARS = 256;

/** What `fetch` reads as a slash, and others as a part of the host. */
const BACKSLASH_BEFORE_PATH = /^[^/?#]*(?:\/\/)?[^/?#]*\\/;

/** The refusal of a host that is, or may be, inside a network. */
const NOT_ALLOWED = "url host is not allowed";

/**
 * Why nothing is sent to a URL, or nothing if it may be.
 *
 * The host is judged as `fetch` reads it, so an address in disguise is one
 * here too. What a name leads to is not looked up: Cloudflare connects a Worker
 * to no private address.
 */
export function webhookUrlProblem(url: string): string | undefined {
  const parsed = URL.parse(url);
  if (parsed === null) {
    return "url is not a valid URL";
  }
  if (parsed.protocol !== "https:") {
    return "url must use https";
  }
  if (BACKSLASH_BEFORE_PATH.test(url)) {
    return NOT_ALLOWED;
  }
  // An IPv6 address is in brackets, and nothing else has any.
  const host = parsed.hostname.replace(/[[\]]/g, "").replace(/\.$/, "");
  let address: string | undefined;
  try {
    // Of several, which only this machine's own name has, one tells enough.
    [address] = addressesInHost(host);
  } catch {
    return NOT_ALLOWED;
  }
  const isPublic =
    address === undefined
      ? // A name of a single part is one of the network that asks for it.
        host.includes(".")
      : classifyEgressAddress(ipAddress(address) as IpAddress) === "public";
  return isPublic ? undefined : NOT_ALLOWED;
}

/** Whether a webhook asked for an event. */
function wants({ webhook_id, event_types: types, pattern }: WebhookRecord, { type, data }: SessionEvent): boolean {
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
    console.warn(`webhook pattern not used webhook=${webhook_id} reason=${(error as PatternError).message}`);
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
      console.warn(`webhook backlog full, event dropped type=${event.type} session=${sessionId}`);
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
      console.warn(`webhook not delivered url=${displayUrl(url)} reason=${problem}`);
    }
  }
}
