//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What somebody types into a terminal from a browser.
 *
 * Port of `_handle_input` of the Python module
 * `provide.uterm.server.bridge.routes.browser_handlers`.
 */

import type { BrowserRole } from "../hub/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { typedKeys } from "./event-log.ts";
import type { InputPolicyContext, InputPolicyGate } from "./input-policy.ts";
import { splitCommand } from "./rest-input.ts";
import type { SessionHub } from "./session-hub.ts";
import type { BrowserPeer } from "./ws/browser-peer.ts";

/** What became of something typed. */
export type InputOutcome =
  | "ignored"
  | "buffered"
  | "invalid_owner"
  | "blocked"
  | "collision"
  | "held"
  | "send_failed"
  | "sent";

/** Who is typing, and where. */
export interface BrowserTyping {
  hub: SessionHub;
  workerId: string;
  peer: BrowserPeer;
}

const ROLES_BY_WEIGHT: readonly BrowserRole[] = ["admin", "operator", "viewer"];

/** Who types, as the policy is told: the strongest role the caller has anywhere. */
export function inputContext(workerId: string, principal: ServerPrincipal): InputPolicyContext {
  return {
    workerId,
    clientId: principal.subject_id,
    role: ROLES_BY_WEIGHT.find((role) => principal.roles.has(role)) ?? "viewer",
    action: "input",
    // These two and no more: the policy engine is not to have the token's claims.
    metadata: { principal: { subject_id: principal.subject_id, roles: [...principal.roles].sort() } },
  };
}

/**
 * Type `data` into the worker, if the browser may and the policy lets it.
 *
 * @param replayedUnder What the browser typed while an earlier command of its
 *   waited, delivered now: under the ownership that command was typed under.
 */
export async function typeFromBrowser(
  typing: BrowserTyping,
  data: string,
  replayedUnder?: number,
): Promise<InputOutcome> {
  const { hub, workerId, peer } = typing;
  if (data === "") {
    return "ignored";
  }
  if (replayedUnder === undefined && hub.heldInput.waits(peer)) {
    if (!hub.heldInput.keep(peer, data)) {
      await peer.complain("Input too long.");
      return "blocked";
    }
    return "buffered";
  }
  // Fixed before anything is awaited: what is delivered at the end is delivered
  // under this ownership or not at all.
  const generation = replayedUnder ?? hub.lease.captureInputOwnership(workerId, peer);
  if (generation === undefined) {
    return "invalid_owner";
  }
  if (data.length > hub.maxInputChars) {
    await peer.complain("Input too long.");
    return "blocked";
  }
  if (hub.inputPolicy === undefined) {
    return deliver(typing, data, generation);
  }

  const judge = (part: string, command: string) =>
    judged(hub.inputPolicy as InputPolicyGate, typing, part, command, generation);
  if (!/[\r\n]/.test(data) && hub.store.bufferedFor(peer) === undefined) {
    // The start of a line, which no terminal is to show before it is judged.
    const stopped = await judge(data, data);
    if (stopped !== undefined) {
      return stopped;
    }
  }
  const command = hub.store.bufferAndGetCommand(peer, data);
  if (command === undefined) {
    return "buffered";
  }
  const parts = splitCommand(command);
  for (const part of parts.length > 1 ? parts : [command]) {
    const stopped = await judge(part, command);
    if (stopped !== undefined) {
      return stopped;
    }
  }
  return deliver(typing, command, generation);
}

/** Send what was allowed. */
async function deliver(
  { hub, workerId, peer }: BrowserTyping,
  data: string,
  generation: number,
): Promise<InputOutcome> {
  const message = { type: "input", data, ts: hub.wallNow() };
  const failure = await hub.lease.sendOwned(workerId, message, peer, generation);
  if (failure === "invalid_owner") {
    return "invalid_owner";
  }
  if (failure !== undefined) {
    await peer.complain("Worker connection lost.");
    return "send_failed";
  }
  await hub.appendEvent(workerId, "input_send", { owner: "dashboard_ws", keys: typedKeys(data) });
  return "sent";
}

/** Ask the policy about `part`. Unless it allows it, `command` is refused or waits for approval. */
async function judged(
  policy: InputPolicyGate,
  { hub, workerId, peer }: BrowserTyping,
  part: string,
  command: string,
  generation: number,
): Promise<InputOutcome | undefined> {
  const context = inputContext(workerId, peer.principal);
  const decision = await policy.interceptInput(part, context);
  if (decision.action === "allow") {
    return undefined;
  }
  if (decision.action !== "hold") {
    await peer.complain(`Command part blocked by policy: ${part}`);
    return "blocked";
  }
  const createdAt = hub.wallNow();
  const request = hub.approvals.add({
    id: decision.requestId || crypto.randomUUID(),
    workerId,
    submitterId: context.clientId,
    command,
    status: "pending",
    createdAt,
    expiresAt: createdAt + decision.timeoutS,
    originBrowser: peer,
    ownershipGeneration: generation,
  });
  if (request === undefined) {
    await peer.complain("Approval request ID collision.");
    return "collision";
  }
  hub.heldInput.hold(peer);
  await hub.approvalFlow.announce(request);
  return "held";
}
