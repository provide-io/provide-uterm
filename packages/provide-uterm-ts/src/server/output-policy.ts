//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What is hidden from whom in what a terminal shows. */

import { createHash } from "node:crypto";
import type { BrowserRole, OutputRules } from "../hub/index.ts";
import { defaultRedactionRules, type RedactionRule } from "../redaction/index.ts";
import type { RoleHolder } from "./policy-role.ts";
import { PolicyWebhook } from "./policy-webhook.ts";

/** Whoever reads: a browser or a request, with the principal behind it. */
export interface Reader {
  readonly principal: RoleHolder;
  /** Whether it is there to watch a public session of a tenant that its person is not of. */
  readonly onlyWatches?: boolean;
}

/** What `role` may not see of what `workerId` shows. The role is the one on this server, not the one in a session. */
export type OutputPolicy = (reader: { workerId: string; role: BrowserRole }) => Promise<readonly RedactionRule[]>;

/** What must be hidden from a reader is not known, so nothing can be shown. */
export class OutputPolicyUnavailableError extends Error {
  readonly workerId: string;

  constructor(workerId: string, cause: unknown) {
    super(String(cause), { cause });
    this.workerId = workerId;
  }
}

/**
 * The policy as the hub's services ask it, whose readers are the connections they write to.
 *
 * It throws an {@link OutputPolicyUnavailableError} when it cannot be asked.
 *
 * @param roleOf What the policy is told of a caller.
 */
export function rulesOf(
  policy: OutputPolicy | undefined,
  roleOf: (caller: RoleHolder) => BrowserRole,
): OutputRules | undefined {
  return (
    policy &&
    (async ({ workerId, ws }) => {
      const role = roleOf((ws as Reader).principal);
      try {
        return await policy({ workerId, role });
      } catch (error) {
        throw new OutputPolicyUnavailableError(workerId, error);
      }
    })
  );
}

const portable = /^(?:[a-zA-Z0-9 _:@/=-]|\\[dws.]|\[0-9\]|\[A-Za-z0-9\])+\+?$/;

/** Reject the whole answer on any malformed or unsupported rule. */
export function outputRules(items: unknown): readonly RedactionRule[] {
  if (!Array.isArray(items) || items.length > 32) return defaultRedactionRules();
  const rules: RedactionRule[] = [];
  for (const item of items) {
    const pattern: unknown = item?.pattern;
    const replacement: unknown = item?.replacement === undefined ? "[REDACTED]" : item.replacement;
    if (
      typeof pattern !== "string" ||
      pattern.length > 256 ||
      !portable.test(pattern) ||
      typeof replacement !== "string" ||
      !/^[ -~]{1,64}$/.test(replacement)
    )
      return defaultRedactionRules();
    rules.push({ pattern, replacement });
  }
  return rules;
}

/** Look up rules by reader role without sending any terminal text. */
export function configuredOutputPolicy(
  config: Readonly<Record<string, unknown>>,
  now?: (() => number) | undefined,
): OutputPolicy | undefined {
  const g = config.governance as {
    output_policy: string;
    output_policy_webhook_url: string;
    output_policy_webhook_timeout_s: number;
    output_policy_webhook_secret: string | null;
  };
  if (g.output_policy === "default") return async () => defaultRedactionRules();
  if (g.output_policy !== "webhook") return undefined;
  const security = config.security as { egress_proxy_url: string | null };
  const webhook = new PolicyWebhook({
    url: g.output_policy_webhook_url,
    secret: g.output_policy_webhook_secret ?? undefined,
    timeoutS: g.output_policy_webhook_timeout_s,
    egressProxyUrl: security.egress_proxy_url ?? undefined,
    now,
  });
  type Decision = { result: Promise<readonly RedactionRule[]>; expires: number };
  const answers = new Map<string, Decision>();
  return async ({ workerId, role }) => {
    const question = {
      action: "get_redaction_rules",
      worker_id: workerId,
      role,
      client_id: null,
      tenant_id: null,
      session_tenant_id: null,
      metadata: null,
    };
    const key = createHash("sha256").update(JSON.stringify(question)).digest("hex");
    const cached = answers.get(key);
    if (cached && cached.expires > performance.now()) return (await cached.result).map((rule) => ({ ...rule }));
    answers.delete(key);
    if (answers.size >= 256) {
      for (const [id, entry] of answers) {
        if (Number.isFinite(entry.expires)) {
          answers.delete(id);
          break;
        }
      }
      if (answers.size >= 256) return defaultRedactionRules();
    }
    // Set the deadline only after the answer arrives. Concurrent readers
    // of the very same question share the pending promise.
    const entry: Decision = {
      expires: Number.POSITIVE_INFINITY,
      result: webhook
        .ask(question)
        .then((answer) => outputRules(answer?.rules))
        .catch(() => defaultRedactionRules())
        .finally(() => {
          entry.expires = performance.now() + 1000;
        }),
    };
    answers.set(key, entry);
    return (await entry.result).map((rule) => ({ ...rule }));
  };
}
