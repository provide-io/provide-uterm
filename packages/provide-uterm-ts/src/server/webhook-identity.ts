//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who a caller is, by asking an external service: `auth.webhook_idp_url`.
 *
 * Port of the Python module `provide.uterm.server.auth_webhook`. The service is
 * shown the few headers and cookies that carry credentials. Its answer has to be
 * signed over its own bytes, must not have been given before, and is taken for
 * nothing else than what it plainly says.
 */

import { randomBytes } from "node:crypto";
import { canonicalTenantId } from "../auth/tenancy.ts";
import { parseJson } from "../control-channel/index.ts";
import { displayUrl, failureText } from "../egress/index.ts";
import type { OutboundAnswer } from "../egress/send.ts";
import { pyStr, pyStrip } from "../pycompat/index.ts";
import {
  anonymousPrincipal,
  digestsMatch,
  filterKnownRoles,
  type ServerPrincipal,
  verifiedDigest,
  WEBHOOK_MAX_AGE_S,
} from "../serverauth/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";
import type { AuditLog } from "./audit-log.ts";
import { cookiesOf } from "./cookies.ts";
import type { Caller, IdentityProvider } from "./identity.ts";
import { askWebhook, type WebhookEndpoint } from "./webhook-question.ts";

/** How many answers are remembered, so that none is taken twice. */
const REPLAY_CACHE_MAX_ENTRIES = 4096;

/** How the service is asked, and what it makes of the answer. */
export interface WebhookIdentityOptions extends WebhookEndpoint {
  /** The headers passed on, in lower case. No other is. */
  forwardHeaders: ReadonlySet<string>;
  /** The cookies passed on. No other is. */
  forwardCookies: ReadonlySet<string>;
  /** Whether an answer must be signed. */
  requireSignedResponse: boolean;
  /** Whether an answer must repeat the nonce of the request. One that repeats another is always refused. */
  requireResponseNonce: boolean;
  audit: AuditLog;
  logger: Logger;
}

/** The answers seen lately, by the digest each was signed with. Oldest first, and bounded. */
export class ReplayCache {
  readonly #seen = new Map<string, number>();
  readonly #maxEntries: number;

  constructor(maxEntries = REPLAY_CACHE_MAX_ENTRIES) {
    this.#maxEntries = maxEntries;
  }

  /** Whether `digest` was seen before. It has been from now on. */
  seenOrRecord(digest: string, now: number): boolean {
    for (const [one, at] of this.#seen) {
      // Good from one freshness window before its timestamp until one after it.
      if (now - at <= 2 * WEBHOOK_MAX_AGE_S) {
        break;
      }
      this.#seen.delete(one);
    }
    if (this.#seen.has(digest)) {
      return true;
    }
    this.#seen.set(digest, now);
    if (this.#seen.size > this.#maxEntries) {
      this.#seen.delete(this.#seen.keys().next().value as string);
    }
    return false;
  }
}

export class WebhookIdentity implements IdentityProvider {
  readonly #options: WebhookIdentityOptions;
  readonly #answers = new ReplayCache();

  constructor(options: WebhookIdentityOptions) {
    this.#options = options;
  }

  async principal({ headers }: Caller): Promise<ServerPrincipal> {
    const { audit, forwardCookies, forwardHeaders, logger, requireResponseNonce, url } = this.#options;
    const nonce = randomBytes(16).toString("base64url");
    const passedOn = [...forwardHeaders].map((name) => [name, headers.get(name)]).filter(([, value]) => value !== null);
    const question = {
      headers: Object.fromEntries(passedOn),
      cookies: Object.fromEntries([...cookiesOf(headers)].filter(([name]) => forwardCookies.has(name))),
      action: "resolve_principal",
      nonce,
    };
    try {
      const answer = await askWebhook(this.#options, question, { headers: { "X-Uterm-Nonce": nonce } });
      this.#check(answer);
      return principalIn(answer.body, nonce, requireResponseNonce);
    } catch (caught) {
      // One that answers "no" ends up here just as one that is down.
      const [shown, error] = [displayUrl(url), failureText(caught, url)];
      logger.warn({ url: shown, error: diagnosticCode(caught) }, "webhook_auth_failed");
      audit.record({ action: "auth.webhook_idp_failure", detail: { url: shown, error } });
      return anonymousPrincipal();
    }
  }

  /** Whether the answer is the service's own, and new. Before anything in it is read. */
  #check({ status, headers, body }: OutboundAnswer): void {
    const { now, requireSignedResponse, secret } = this.#options;
    if (status < 200 || status >= 300) {
      throw new Error(`HTTP ${status}`);
    }
    if (!requireSignedResponse) {
      return;
    }
    const [signature, timestamp] = ["x-uterm-signature", "x-uterm-timestamp"].map((name) => headers[name]?.toString());
    const at = now();
    const digest = verifiedDigest(secret, body, signature, timestamp, { now: at });
    if (digest === undefined) {
      throw new Error("webhook IdP response signature verification failed");
    }
    // By the digest, and not the header: whoever replays an answer may spell
    // that in another way that verifies.
    if (this.#answers.seenOrRecord(digest, at)) {
      throw new Error("webhook IdP response replay detected");
    }
  }
}

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const isListOfStrings = (value: unknown): value is string[] =>
  Array.isArray(value) && value.every((one) => typeof one === "string");

/** Who an answer says it is. What is not as described is refused and not guessed at. */
function principalIn(body: Uint8Array, nonce: string, requireNonce: boolean): ServerPrincipal {
  const answer = parseJson(new TextDecoder("utf-8", { fatal: true }).decode(body));
  if (!isObject(answer)) {
    throw new Error("webhook IdP response is not a JSON object");
  }
  const { nonce: echoed = null, subject_id: subjectId, roles = [], scopes = [], claims = {} } = answer;
  const { display_name: displayName = null, tenant_id: tenantId = null } = answer;
  if (echoed === null ? requireNonce : !digestsMatch(pyStr(echoed), nonce)) {
    throw new Error("webhook IdP response nonce missing or mismatched");
  }
  if (typeof subjectId !== "string" || pyStrip(subjectId) === "") {
    throw new Error("webhook IdP response missing subject_id");
  }
  if (!isListOfStrings(roles)) {
    throw new Error("webhook IdP response roles must be a list of strings");
  }
  if (!isListOfStrings(scopes)) {
    // One that went missing would be a grant nobody meant.
    throw new Error("webhook IdP response scopes must be a list of strings");
  }
  if (!isObject(claims)) {
    throw new Error("webhook IdP response claims must be an object");
  }
  if (displayName !== null && typeof displayName !== "string") {
    throw new Error("webhook IdP response display_name must be a string");
  }
  if (tenantId !== null && (typeof tenantId !== "string" || canonicalTenantId(tenantId) !== tenantId)) {
    throw new Error("webhook IdP response tenant_id must be the id of a tenant");
  }
  return {
    ...anonymousPrincipal(),
    subject_id: subjectId,
    tenant_id: tenantId,
    roles: filterKnownRoles(roles),
    scopes: new Set(scopes),
    claims,
  };
}
