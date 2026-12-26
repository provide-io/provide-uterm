//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Asks the operator's policy engine, `governance.policy_webhook_url`, before a
 * command goes to a group.
 *
 * Port of `WebhookFanOutPolicyGate` of `provide.uterm.server.bridge.hub.ext`.
 */

import type { FanOutPolicyGate } from "../fanout/index.ts";
import {
  decisionIn,
  type PolicyDecision,
  PolicyWebhook,
  type PolicyWebhookOptions,
  withoutKnownSecrets,
} from "./policy-webhook.ts";

/** Refuses whatever the webhook does not clearly allow or hold. */
export class WebhookFanOutPolicyGate implements FanOutPolicyGate {
  readonly #webhook: PolicyWebhook;

  constructor(options: PolicyWebhookOptions) {
    this.#webhook = new PolicyWebhook(options);
  }

  interceptFanout(
    command: string,
    { worker_id, client_id, role, metadata }: Record<string, unknown>,
    groupId: string,
  ): Promise<PolicyDecision> {
    const question = {
      worker_id,
      client_id,
      role,
      command: withoutKnownSecrets(command),
      group_id: groupId,
      metadata,
    };
    return this.#webhook.decide(question, decisionIn);
  }
}
