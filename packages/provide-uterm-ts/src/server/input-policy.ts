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

import {
  DENY,
  decisionIn,
  type PolicyDecision,
  PolicyWebhook,
  type PolicyWebhookOptions,
  withoutKnownSecrets,
} from "./policy-webhook.ts";

/** Who is typing, and where. */
export interface InputPolicyContext {
  workerId: string;
  /** The authenticated subject, or `anonymous`: a name within `tenantId`. */
  clientId: string;
  tenantId: string | null;
  /** The tenant that the session is of. */
  sessionTenantId: string | null;
  role: string | null;
  action: string;
  metadata: Readonly<Record<string, unknown>>;
}

/** What to do with some input: type it, refuse it, or hold it for approval. */
export type InputDecision = PolicyDecision;

/** Asked before anything is typed. */
export interface InputPolicyGate {
  interceptInput(data: string, context: InputPolicyContext): Promise<InputDecision>;
}

/** Asks an external webhook, and refuses whatever it does not clearly allow. */
export class WebhookInputPolicyGate implements InputPolicyGate {
  readonly #webhook: PolicyWebhook;

  constructor(options: PolicyWebhookOptions) {
    this.#webhook = new PolicyWebhook(options);
  }

  interceptInput(data: string, context: InputPolicyContext): Promise<InputDecision> {
    return this.#webhook.decide(
      {
        worker_id: context.workerId,
        client_id: context.clientId,
        tenant_id: context.tenantId,
        session_tenant_id: context.sessionTenantId,
        role: context.role,
        action: context.action,
        data: withoutKnownSecrets(data),
        metadata: context.metadata,
      },
      (answer) =>
        // The other form an answer may take. Only `true` is a yes.
        "action" in answer ? decisionIn(answer) : { ...DENY, action: answer.allow === true ? "allow" : "deny" },
    );
  }
}
