//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The input policy for what the holder of a lease types.
 *
 * Port of `provide.uterm.server.bridge.routes.rest_input` and of the splitter
 * it uses, `bridge.hub.semantics`. Without it, whoever may take a session over
 * could type what the policy forbids. What is not delivered yet, half a line or
 * a command that waits for approval, is kept on the lease and goes with it.
 */

import type { HijackSession } from "../hub/index.ts";
import { pyStrip } from "../pycompat/index.ts";
import type { InputPolicyContext, InputPolicyGate } from "./input-policy.ts";
import type { SessionHub } from "./session-hub.ts";

/** What the lease routes say about a lease that is gone. */
export const INVALID_LEASE_ERROR = "Invalid or expired hijack session.";

/** Who is typing through which lease. */
export interface RestTyping {
  hub: SessionHub;
  hijackId: string;
  context: InputPolicyContext;
}

/** The operators between commands. The doubled ones first, being the longer match. */
const OPERATORS = ["&&", "||", ";", "|"];

/** The commands a line chains, told apart as a shell would: quotes and escapes hold one together. */
export function splitCommand(line: string): string[] {
  const parts: string[] = [];
  let quote = "";
  let start = 0;
  let at = 0;
  while (at < line.length) {
    const char = line.charAt(at);
    const operator = quote === "" ? OPERATORS.find((text) => line.startsWith(text, at)) : undefined;
    if (operator !== undefined) {
      parts.push(line.slice(start, at));
      start = at + operator.length;
      at = start;
      continue;
    }
    if (char === "\\" && quote !== "'") {
      // And whatever it escapes.
      at += 2;
      continue;
    }
    if (char === quote) {
      quote = "";
    } else if (quote === "" && (char === "'" || char === '"')) {
      quote = char;
    }
    at += 1;
  }
  parts.push(line.slice(start));
  return parts.map(pyStrip).filter((part) => part !== "");
}

const endsALine = (text: string): boolean => /[\r\n]/.test(text);

const refusal = (status: number, error: string): Response => Response.json({ error }, { status });

/** The live lease, or why it can take no input. */
function waitingLease({ hub, hijackId, context }: RestTyping): HijackSession | Response {
  const lease = hub.liveLease(context.workerId, hijackId);
  if (lease === undefined) {
    return refusal(404, INVALID_LEASE_ERROR);
  }
  return lease.awaitingApproval === undefined ? lease : refusal(409, "Earlier input is waiting for approval.");
}

/**
 * What to type for `keys`, or the answer if nothing is.
 *
 * A line that is not complete is kept, since a command sent in pieces would
 * escape judgement. The text returned is then the whole line.
 */
export async function admitRestInput(
  policy: InputPolicyGate,
  typing: RestTyping,
  keys: string,
): Promise<string | Response> {
  const { hub } = typing;
  // An approval nobody gave in time holds the lease no longer.
  await hub.approvals.cleanupExpired();
  const before = waitingLease(typing);
  if (before instanceof Response) {
    return before;
  }
  if (!before.inputLine && !endsALine(keys)) {
    const stopped = await judge(policy, typing, keys, keys);
    if (stopped !== undefined) {
      return stopped;
    }
  }

  const lease = waitingLease(typing);
  if (lease instanceof Response) {
    return lease;
  }
  const command = (lease.inputLine ?? "") + keys;
  lease.inputLine = undefined;
  if (command.length > hub.maxBufferChars) {
    return refusal(400, "Input too long.");
  }
  if (!endsALine(command)) {
    lease.inputLine = command;
    return Response.json({ ok: false, status: "buffered" }, { status: 202 });
  }

  const parts = splitCommand(command);
  for (const part of parts.length > 1 ? parts : [command]) {
    const stopped = await judge(policy, typing, part, command);
    if (stopped !== undefined) {
      return stopped;
    }
  }
  return command;
}

/** Ask the policy about `part`; unless it allows it, refuse or hold `command`. */
async function judge(
  policy: InputPolicyGate,
  typing: RestTyping,
  part: string,
  command: string,
): Promise<Response | undefined> {
  const { hub, hijackId, context } = typing;
  const decision = await policy.interceptInput(part, context);
  if (decision.action === "allow") {
    return undefined;
  }
  if (decision.action !== "hold") {
    return refusal(403, `Command part blocked by policy: ${part}`);
  }
  const lease = waitingLease(typing);
  if (lease instanceof Response) {
    return lease;
  }
  const createdAt = hub.wallNow();
  const approval = hub.approvals.add({
    id: decision.requestId || crypto.randomUUID(),
    workerId: context.workerId,
    submitterId: context.clientId,
    command,
    status: "pending",
    createdAt,
    expiresAt: createdAt + decision.timeoutS,
    restHijackId: hijackId,
  });
  if (approval === undefined) {
    return refusal(409, "Approval request ID collision.");
  }
  lease.awaitingApproval = approval.id;
  const known = { request_id: approval.id, expires_at: approval.expiresAt };
  await hub.router.broadcast(context.workerId, { type: "approval_pending", command, ...known });
  return Response.json({ ok: false, status: "approval_required", ...known }, { status: 202 });
}
