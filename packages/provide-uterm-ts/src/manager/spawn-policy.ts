//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who is asked before an agent is started.
 *
 * Port of the policy gates of `provide.uterm.manager.ext`.
 */

import { createHmac } from "node:crypto";
import { displayUrl, type OutboundWay, sendChecked } from "../egress/index.ts";
import { pyJsonDumps } from "../pycompat/index.ts";
import { responseSignatureOk, webhookAllows } from "../serverauth/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";

/** What is to be started. */
export interface SpawnQuestion {
  agent_id: string;
  config_path: string;
  /** The configuration, as it is written. */
  raw_config: Record<string, unknown>;
}

/** Whether an agent may be started. One that cannot tell says no. */
export type SpawnPolicy = (question: SpawnQuestion) => Promise<boolean>;

/** Where the webhook is, and how it is asked. */
export interface SpawnWebhook extends OutboundWay {
  url: string;
  /** Signs what is asked, and has to have signed what is answered. Empty for neither. */
  secret: string;
  timeoutS: number;
  /** Wall clock in seconds. */
  now: () => number;
  logger: Logger;
}

/** Whether there is nothing in `value` that JSON has no form for, such as a date or a set, which YAML both has. */
function isJson(value: unknown): boolean {
  if (typeof value !== "object" || value === null) {
    return true;
  }
  return (isRecordLiteral(value) || Array.isArray(value)) && Object.values(value).every(isJson);
}

function isRecordLiteral(value: object): boolean {
  return Object.prototype.toString.call(value) === "[object Object]";
}

/** A policy that is a webhook: only a 200 of its own that says `"allow": true` is a yes. */
export function webhookPolicy({ url, secret, timeoutS, now, logger, ...way }: SpawnWebhook): SpawnPolicy {
  return async (question) => {
    try {
      if (!isJson(question.raw_config)) {
        // Whoever decides has to know what about.
        throw new Error("the configuration holds what JSON has no form for");
      }
      // The signature is of these very bytes, which the reference would send as well.
      const body = pyJsonDumps(question);
      const headers: Record<string, string> = { "Content-Type": "application/json" };
      if (secret !== "") {
        headers["X-Signature"] = `sha256=${createHmac("sha256", secret).update(body).digest("hex")}`;
      }
      const answer = await sendChecked({ ...way, method: "POST", url, body, headers, timeoutS });
      return (
        answer.status === 200 &&
        responseSignatureOk(secret, answer.body, answer.headers, now()) &&
        webhookAllows(answer.body.toString())
      );
    } catch (error) {
      logger.warn({ url: displayUrl(url), error: diagnosticCode(error) }, "spawn_policy_webhook_failed");
      return false;
    }
  };
}
