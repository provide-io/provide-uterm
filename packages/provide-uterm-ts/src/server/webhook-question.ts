//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A question to a service the operator configured, signed when it shares a secret with this server. */

import { parseJson } from "../control-channel/index.ts";
import { failureText, type OutboundWay, sendChecked } from "../egress/index.ts";
import type { OutboundAnswer } from "../egress/send.ts";
import { buildWebhookSignature, responseSignatureOk } from "../serverauth/index.ts";
import { outboundWay } from "./feature.ts";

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
 * The service that `[governance]` names with `<name>_url`, if it names one.
 *
 * @param timeoutS How long it has where there is no `<name>_timeout_s`.
 */
export function governanceWebhook(
  app: Parameters<typeof outboundWay>[0] & { clock: () => number },
  name: string,
  timeoutS = 0,
): WebhookEndpoint | undefined {
  const governance = app.config.governance as Readonly<Record<string, unknown>>;
  const url = governance[`${name}_url`] as string | null;
  return url
    ? {
        ...outboundWay(app),
        url,
        secret: governance[`${name}_secret`] as string | null,
        timeoutS: (governance[`${name}_timeout_s`] as number | undefined) ?? timeoutS,
        now: app.clock,
      }
    : undefined;
}

/**
 * Post `payload` as JSON.
 *
 * @throws When the service cannot be reached or does not answer in time.
 */
export function askWebhook(
  endpoint: WebhookEndpoint,
  payload: unknown,
  options: PostOptions = {},
): Promise<OutboundAnswer> {
  return postSigned(endpoint, signedBody(endpoint, payload), options);
}

/** What goes with a request beside its body. */
interface PostOptions {
  headers?: Record<string, string>;
  /** Do not read what is answered. */
  statusOnly?: boolean;
}

/** A body, and the headers that say it is from somebody who holds the secret. */
export interface SignedBody {
  body: string;
  signed: Readonly<Record<string, string>>;
}

/** `payload` as JSON, signed as of now. */
export function signedBody({ secret, now }: WebhookEndpoint, payload: unknown): SignedBody {
  const body = JSON.stringify(payload);
  const signed: Record<string, string> = {};
  if (secret) {
    signed["X-Uterm-Timestamp"] = String(now());
    signed["X-Uterm-Signature"] = buildWebhookSignature(secret, Buffer.from(body), signed["X-Uterm-Timestamp"]);
  }
  return { body, signed };
}

/** Post what was signed before, as {@link askWebhook} does. */
export function postSigned(
  { secret: _secret, now: _now, ...way }: WebhookEndpoint,
  { body, signed }: SignedBody,
  { headers, statusOnly }: PostOptions = {},
): Promise<OutboundAnswer> {
  return sendChecked({
    ...way,
    method: "POST",
    body,
    headers: { "Content-Type": "application/json", ...headers, ...signed },
    statusOnly,
  });
}

/** Why there is no answer to a question. Its text is fit to be shown. */
export class NoAnswerError extends Error {
  override readonly name = "NoAnswerError";
  /** Whether somebody answered who does not hold the secret. */
  readonly isForged: boolean;

  constructor(message: string, isForged = false) {
    super(message);
    this.isForged = isForged;
  }
}

/**
 * What a service answers to `question`: an object in a 200, signed when there is a secret.
 *
 * @throws {NoAnswerError} When it answers nothing of the kind.
 */
export async function answerTo(endpoint: WebhookEndpoint, question: unknown): Promise<Record<string, unknown>> {
  let answer: OutboundAnswer;
  try {
    answer = await askWebhook(endpoint, question);
  } catch (error) {
    throw new NoAnswerError(failureText(error, endpoint.url));
  }
  const { status, body, headers } = answer;
  if (status !== 200) {
    throw new NoAnswerError(`HTTP ${status}`);
  }
  if (!responseSignatureOk(endpoint.secret, body, headers, endpoint.now())) {
    throw new NoAnswerError("the answer is not signed with the shared secret", true);
  }
  const read = parsed(body);
  if (typeof read !== "object" || read === null || Array.isArray(read)) {
    throw new NoAnswerError("the answer is not a JSON object");
  }
  return read as Record<string, unknown>;
}

function parsed(body: Uint8Array): unknown {
  try {
    return parseJson(new TextDecoder("utf-8", { fatal: true }).decode(body));
  } catch {
    return undefined;
  }
}
