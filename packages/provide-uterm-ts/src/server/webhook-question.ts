//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A question to a service the operator configured, signed when it shares a secret with this server. */

import { type OutboundWay, sendChecked } from "../egress/index.ts";
import type { OutboundAnswer } from "../egress/send.ts";
import { buildWebhookSignature } from "../serverauth/index.ts";

/** Where a service is, and how it is asked. */
export interface WebhookEndpoint extends OutboundWay {
  url: string;
  /** Signs what is asked. */
  secret?: string | null | undefined;
  /** For all of it. */
  timeoutS: number;
  /** Wall clock in seconds. */
  now: () => number;
}

/**
 * Post `payload` as JSON.
 *
 * @throws When the service cannot be reached or does not answer in time.
 */
export function askWebhook(
  { secret, now, ...way }: WebhookEndpoint,
  payload: unknown,
  { headers, statusOnly }: { headers?: Record<string, string>; statusOnly?: boolean } = {},
): Promise<OutboundAnswer> {
  const body = JSON.stringify(payload);
  const signed: Record<string, string> = {};
  if (secret) {
    signed["X-Uterm-Timestamp"] = String(now());
    signed["X-Uterm-Signature"] = buildWebhookSignature(secret, Buffer.from(body), signed["X-Uterm-Timestamp"]);
  }
  return sendChecked({
    ...way,
    method: "POST",
    body,
    headers: { "Content-Type": "application/json", ...headers, ...signed },
    statusOnly,
  });
}
