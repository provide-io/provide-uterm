//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who decides whether what somebody types may reach a terminal.
 *
 * Port of the input half of `provide.uterm.server.bridge.hub.ext`: the gate an
 * embedder may supply, and the one that asks the operator's own policy engine,
 * `governance.policy_webhook_url`.
 */

import { assertWebhookTargetAllowed, type Resolver } from "../egress/index.ts";
import type { OutboundPost } from "../egress/send.ts";
import { defaultRedactionRules, StreamRedactor } from "../redaction/index.ts";
import { buildWebhookSignature, responseSignatureOk } from "../serverauth/index.ts";
import { coerceInt } from "../serverconfig/schema.ts";

/** Who is typing, and where. */
export interface InputPolicyContext {
  workerId: string;
  /** The authenticated subject, or `anonymous`. */
  clientId: string;
  role: string | null;
  action: string;
  metadata: Readonly<Record<string, unknown>>;
}

/** What to do with some input: type it, refuse it, or hold it for approval. */
export interface InputDecision {
  action: "allow" | "deny" | "hold";
  /** What a held command is to be known by. Made up when the policy names none. */
  requestId?: string | undefined;
  /** How long a held command waits for somebody, in seconds. */
  timeoutS: number;
}

/** Asked before anything is typed. */
export interface InputPolicyGate {
  interceptInput(data: string, context: InputPolicyContext): Promise<InputDecision>;
}

/** How long a command waits for approval unless the policy says otherwise. */
export const DEFAULT_APPROVAL_TIMEOUT_S = 60;

/** Construction options for {@link WebhookInputPolicyGate}. */
export interface WebhookInputPolicyOptions {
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

/** The answer to whatever cannot be read as one. */
export const DENY: InputDecision = { action: "deny", timeoutS: DEFAULT_APPROVAL_TIMEOUT_S };
const ACTIONS: ReadonlySet<unknown> = new Set(["allow", "deny", "hold"]);

/** Every secret the server knows the look of, masked. */
const REDACTOR = new StreamRedactor(defaultRedactionRules());

/** Wall-clock seconds. */
function wallNow(): number {
  return Date.now() / 1000;
}

/** Read the decision out of an answer. Anything but a plain one is a refusal. */
export function decisionIn(answer: Record<string, unknown>): InputDecision {
  if (!("action" in answer)) {
    // The other form an answer may take. Only `true` is a yes.
    return answer.allow === true ? { ...DENY, action: "allow" } : DENY;
  }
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
    action: action as InputDecision["action"],
    requestId: (requestId as string | null) ?? undefined,
    timeoutS: read.value as number,
  };
}

/**
 * Asks an external webhook, and refuses whatever it does not clearly allow.
 *
 * Only a 200 the webhook signed is an answer. A forged or replayed one is worth
 * as much as none, which is a refusal.
 */
export class WebhookInputPolicyGate implements InputPolicyGate {
  readonly #options: WebhookInputPolicyOptions;

  constructor(options: WebhookInputPolicyOptions) {
    this.#options = options;
  }

  async interceptInput(data: string, context: InputPolicyContext): Promise<InputDecision> {
    try {
      return await this.#ask({
        worker_id: context.workerId,
        client_id: context.clientId,
        role: context.role,
        action: context.action,
        // The endpoint is not this server, so no password or key goes to it.
        data: REDACTOR.redact(data),
        metadata: context.metadata,
      });
    } catch {
      // Nobody there, or nothing that can be read: no answer is not a yes.
      return DENY;
    }
  }

  async #ask(question: Record<string, unknown>): Promise<InputDecision> {
    const { url, secret, timeoutS, egressProxyUrl, now = wallNow, resolve, dial, ca } = this.#options;
    const body = JSON.stringify(question);
    const route = await assertWebhookTargetAllowed(url, { egressProxyUrl, resolve });
    const { postAlongRoute } = await import("../egress/send.ts");
    const answer = await postAlongRoute({ url, route, body, headers: this.#headers(body), timeoutS, dial, ca });
    if (answer.status !== 200 || !responseSignatureOk(secret, answer.body, answer.headers, now())) {
      return DENY;
    }
    return decisionIn(JSON.parse(answer.body.toString()) as Record<string, unknown>);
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
