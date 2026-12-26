//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The session hub as a fan-out controller drives it. */

import {
  type ApprovalIdentity,
  type EventSubscription,
  type FanOutController,
  type FanOutControllerHub,
  type OutputCapture,
  openOutputCapture,
} from "../fanout/index.ts";
import { redactForRecipient } from "../hub/index.ts";
import type { AuthorizablePrincipal } from "./authorization.ts";
import type { StoredEvent } from "./event-log.ts";
import type { SessionHub } from "./session-hub.ts";

/** Events one capture holds before the oldest go. */
const MAX_CAPTURED_EVENTS = 2000;

/** Sends to the hub's workers, and waits for approval among its held commands. */
export class SessionFanOutHub implements FanOutControllerHub {
  onApprovalExpired: ((approval: ApprovalIdentity) => void) | undefined;
  readonly #hub: SessionHub;

  constructor(hub: SessionHub) {
    this.#hub = hub;
  }

  /** Let `controller`, which was made with this, send what is approved. */
  serve(controller: FanOutController): void {
    this.#hub.approvalFlow.fanOuts = {
      releaseApprovedCommand: (requestId, revision) => controller.releaseApprovedCommand(requestId, revision),
      forget: (approval) => this.onApprovalExpired?.(approval),
    };
  }

  tenantOf(sessionId: string): string | null {
    return this.#hub.tenantOf(sessionId);
  }

  sendWorker(workerId: string, message: Record<string, unknown>): Promise<boolean> {
    return this.#hub.sendWorker(workerId, message);
  }

  broadcast(workerId: string, message: Record<string, unknown>): Promise<void> {
    return this.#hub.router.broadcast(workerId, message);
  }

  async appendEvent(workerId: string, eventType: string, data?: Record<string, unknown>): Promise<void> {
    await this.#hub.appendEvent(workerId, eventType, data);
  }

  /** What a worker printed, as `principal` may read it. */
  async readableOutput(workerId: string, output: string, principal: AuthorizablePrincipal): Promise<string> {
    const reader = { workerId, ws: { principal }, role: undefined };
    const { data } = await redactForRecipient(this.#hub.outputRules, { type: "term", data: output }, reader);
    return data as string;
  }

  addApproval(request: Record<string, unknown>): ApprovalIdentity | undefined {
    return this.#hub.approvals.add({
      id: request.id as string,
      workerId: request.worker_id as string,
      submitterId: request.submitter_id as string,
      submitterTenantId: request.submitter_tenant_id as string | null,
      command: request.command as string,
      status: "pending",
      createdAt: request.created_at as number,
      expiresAt: request.expires_at as number,
      isFanout: true,
      groupId: request.group_id as string,
      workerIds: request.worker_ids as string[],
    });
  }

  async announceHold(requestId: string): Promise<void> {
    const request = this.#hub.approvals.get(requestId);
    if (request !== undefined) {
      await this.#hub.approvalFlow.announce(request);
    }
  }

  openOutputCapture(workerId: string): Promise<OutputCapture | undefined> {
    return openOutputCapture({ subscribe: async () => this.#subscribe(workerId) });
  }

  /** What a worker prints from now on, in order. */
  #subscribe(workerId: string): EventSubscription {
    const queue: (StoredEvent | null)[] = [];
    let wake: () => void = () => undefined;
    const put = (event: StoredEvent | null) => {
      queue.push(event);
      if (queue.length > MAX_CAPTURED_EVENTS) {
        queue.shift();
      }
      wake();
    };
    const stop = this.#hub.events.watch(workerId, {
      onEvent: (event) => {
        if (event.type === "term" || event.type === "snapshot") {
          put(event);
        }
      },
      onClosed: () => put(null),
    });
    return {
      next: async (timeoutMs) => {
        if (queue.length === 0) {
          await new Promise<void>((resolve) => {
            const timer = setTimeout(resolve, timeoutMs);
            wake = () => {
              clearTimeout(timer);
              resolve();
            };
          });
        }
        return queue.shift() as Record<string, unknown> | null | undefined;
      },
      pending: () => queue.length,
      close: async () => stop(),
    };
  }
}
