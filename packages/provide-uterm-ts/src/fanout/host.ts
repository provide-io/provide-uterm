//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a fan-out controller needs of whoever runs the sessions. */

import type { AuthorizablePrincipal } from "../server/authorization.ts";
import type { OutputCapture } from "./collector.ts";

/** A policy decision about a fan-out command. */
export interface FanOutPolicyDecision {
  /** Whether to run it, refuse it, or hold it for approval. */
  action: "allow" | "deny" | "hold";
  /** Why, when it was refused. Surfaced to the caller. */
  reason?: string | undefined;
}

/** Gate consulted before a fan-out command runs. */
export interface FanOutPolicyGate {
  /** Decide what to do with `command` for `groupId`. */
  interceptFanout(command: string, context: Record<string, unknown>, groupId: string): Promise<FanOutPolicyDecision>;
}

/** Exact identity of one store generation of an approval id. */
export interface ApprovalIdentity {
  id: string;
  revision: number;
}

/** The hub surface the controller drives. */
export interface FanOutControllerHub {
  /** The tenant that a session is of, or null for none. */
  tenantOf(sessionId: string): string | null;
  /** Deliver a frame to one worker. Returns whether it was accepted. */
  sendWorker(workerId: string, message: Record<string, unknown>): Promise<boolean>;
  /** Tell a worker's observers something. */
  broadcast(workerId: string, message: Record<string, unknown>): Promise<void>;
  /** Append to a worker's audit log. */
  appendEvent(workerId: string, eventType: string, data?: Record<string, unknown>): Promise<void>;
  /** Register a command held for approval. */
  addApproval(request: Record<string, unknown>): ApprovalIdentity | undefined;
  /** Tell whoever can decide about a held command that it waits. */
  announceHold?(requestId: string): Promise<void>;
  /** Open output capture before a worker can emit anything. */
  openOutputCapture?(workerId: string): Promise<OutputCapture | undefined>;
  /** What a worker printed, as the output policy lets `principal` read it: all of it where there is none. */
  readableOutput(workerId: string, output: string, principal: AuthorizablePrincipal): Promise<string>;
  /** Set by the controller so it hears about approvals that lapse. */
  onApprovalExpired?: ((approval: ApprovalIdentity) => void) | undefined;
}
