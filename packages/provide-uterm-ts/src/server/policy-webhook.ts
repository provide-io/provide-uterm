//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The operator's own policy engine, asked over HTTP.
 *
 * Port of `_GovernanceWebhook` of `provide.uterm.server.bridge.hub.ext`. Only a
 * 200 the webhook signed is an answer. A forged or replayed one is worth as much
 * as none, and none is not a yes.
 */

import { parseJson } from "../control-channel/index.ts";
import { assertWebhookTargetAllowed, type Resolver } from "../egress/index.ts";
import type { OutboundPost } from "../egress/send.ts";
import { defaultRedactionRules, StreamRedactor } from "../redaction/index.ts";
import { buildWebhookSignature, responseSignatureOk } from "../serverauth/index.ts";
import { coerceInt } from "../serverconfig/schema.ts";

/** How long a command waits for approval unless the policy says otherwise. */
export const DEFAULT_APPROVAL_TIMEOUT_S = 60;

/** What the policy engine says about something that is to be typed. */
export interface PolicyDecision {
  action: "allow" | "deny" | "hold";
  /** What a held command is to be known by. Made up when the policy names none. */
  requestId?: string | undefined;
  /** How long a held command waits for somebody, in seconds. */
  timeoutS: number;
  /** Why, for whoever typed it. */
  reason?: string | undefined;
}

/** The answer to whatever cannot be read as one. */
export const DENY: PolicyDecision = { action: "deny", timeoutS: DEFAULT_APPROVAL_TIMEOUT_S };

/** Where the policy engine is, and how it is asked. */
export interface PolicyWebhookOptions {
  url: string;
  /** Signs what is asked, and has to have signed what is answered. */
  secret?: string | undefined;
  timeoutS: number;
  /** `security.egress_proxy_url`. */
  egressProxyUrl?: string | undefined;
  /** Wall clock in seconds. */
  now?: (() => number) | undefined;
  resolve?: Resolver | undefined;
  dial?: OutboundPost["dial"];
  ca?: string | undefined;
}

/** The policy engine `config` names, `governance.policy_webhook_url`, if it names one. */
export function policyWebhookOf(
  config: Readonly<Record<string, unknown>>,
  now: PolicyWebhookOptions["now"],
): PolicyWebhookOptions | undefined {
  const governance = config.governance as {
    policy_webhook_url: string | null;
    policy_webhook_secret: string | null;
    policy_webhook_timeout_s: number;
  };
  const security = config.security as { egress_proxy_url: string | null };
  return governance.policy_webhook_url
    ? {
        url: governance.policy_webhook_url,
        secret: governance.policy_webhook_secret ?? undefined,
        timeoutS: governance.policy_webhook_timeout_s,
        egressProxyUrl: security.egress_proxy_url ?? undefined,
        now,
      }
    : undefined;
}

const ACTIONS: ReadonlySet<unknown> = new Set(["allow", "deny", "hold"]);

/** Every secret the server knows the look of, masked. */
const REDACTOR = new StreamRedactor(defaultRedactionRules());

/** What may leave the server of something typed: the endpoint is not this server, so no password or key goes to it. */
export function withoutKnownSecrets(typed: string): string {
  return REDACTOR.redact(typed);
}

/** Wall-clock seconds. */
function wallNow(): number {
  return Date.now() / 1000;
}

/** Read a decision out of an answer. Anything but a plain one is a refusal. */
export function decisionIn(answer: Record<string, unknown>): PolicyDecision {
  const {
    action,
    request_id: requestId = null,
    timeout_s: timeout = DEFAULT_APPROVAL_TIMEOUT_S,
    reason = null,
  } = answer;
  const read = coerceInt(timeout);
  const usable = ACTIONS.has(action) && [requestId, reason].every((text) => text === null || typeof text === "string");
  if (!usable || "error" in read) {
    return DENY;
  }
  return {
    action: action as PolicyDecision["action"],
    requestId: (requestId as string | null) ?? undefined,
    timeoutS: read.value as number,
    reason: (reason as string | null) ?? undefined,
  };
}

/** Asks one webhook. */
export class PolicyWebhook {
  readonly #options: PolicyWebhookOptions;

  constructor(options: PolicyWebhookOptions) {
    this.#options = options;
  }

  /** What `question` is answered with, as `read` takes it, or a refusal when there is no answer. */
  async decide(
    question: Record<string, unknown>,
    read: (answer: Record<string, unknown>) => PolicyDecision,
  ): Promise<PolicyDecision> {
    try {
      const answer = await this.#ask(question);
      return answer === undefined ? DENY : read(answer);
    } catch {
      // Nobody there, or nothing that can be read: no answer is not a yes.
      return DENY;
    }
  }

  async #ask(question: Record<string, unknown>): Promise<Record<string, unknown> | undefined> {
    const { url, secret, timeoutS, egressProxyUrl, now = wallNow, resolve, dial, ca } = this.#options;
    const body = JSON.stringify(question);
    const route = await assertWebhookTargetAllowed(url, { egressProxyUrl, resolve });
    const { postAlongRoute } = await import("../egress/send.ts");
    const answer = await postAlongRoute({ url, route, body, headers: this.#headers(body), timeoutS, dial, ca });
    if (answer.status !== 200 || !responseSignatureOk(secret, answer.body, answer.headers, now())) {
      return undefined;
    }
    return parseJson(answer.body.toString()) as Record<string, unknown>;
  }

  #headers(body: string): Record<string, string> {
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    const { secret, now = wallNow } = this.#options;
    if (secret) {
      const timestamp = String(now());
      headers["X-Uterm-Timestamp"] = timestamp;
      headers["X-Uterm-Signature"] = buildWebhookSignature(secret, Buffer.from(body), timestamp);
    }
    return headers;
  }
}
