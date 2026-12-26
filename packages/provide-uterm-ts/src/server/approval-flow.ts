//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What happens to a command that waits for somebody to approve it.
 *
 * Port of `approval_announcements` of the Python package
 * `provide.uterm.server.bridge.hub` and of the approval half of its
 * `core_orchestration`.
 *
 * Whoever can decide reads all of the command. Whoever else is shown it reads
 * it without its secrets: it was typed at somebody else's keyboard, and no
 * terminal showed it. A held fan-out belongs to a group, which has neither
 * browsers nor events of its own: it is announced in the sessions it would type
 * in, to those there who can decide, and to nobody else.
 */

import { encodeControlFrame, encodeTerminalData } from "../control-channel/index.ts";
import type { FanOutResult } from "../fanout/index.ts";
import { type BrowserRole, type Connection, onlyWatches, type StoredApprovalRequest } from "../hub/index.ts";
import { pyStrip } from "../pycompat/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { type InputOutcome, typeFromBrowser } from "./browser-input.ts";
import { withoutSecrets } from "./event-log.ts";
import type { SessionHub } from "./session-hub.ts";
import type { BrowserPeer } from "./ws/browser-peer.ts";

/** What a decision came to. */
export interface ApprovalOutcome {
  /** Whether a command that was approved was typed. A rejection always counts as carried out. */
  delivered: boolean;
  /** Why not, or what went wrong after it was. */
  detail?: string | undefined;
}

/** Sends the fan-out commands that were held. */
export interface HeldFanOuts {
  /** Send one, once. Nothing when it is not waiting. */
  releaseApprovedCommand(requestId: string, revision: number): Promise<FanOutResult | undefined>;
  /** Forget one. */
  forget(request: { id: string; revision: number }): void;
}

/** What is left to say of a replay that did not end well. Not here: it did. */
const REPLAY_DETAILS: Partial<Record<InputOutcome, string>> = {
  blocked: "replay_blocked",
  collision: "replay_blocked",
  send_failed: "replay_failed",
  invalid_owner: "replay_failed",
};

/** Decides held commands and tells whoever has to know. */
export class ApprovalFlow {
  /** Where approved fan-out commands go. Unset until something here sends any. */
  fanOuts: HeldFanOuts | undefined;
  readonly #hub: SessionHub;

  constructor(hub: SessionHub) {
    this.#hub = hub;
  }

  /** Tell the session of a held command that it waits: everybody there, or for a group those who can decide. */
  async announce(request: StoredApprovalRequest): Promise<void> {
    const whole = pendingFrame(request, request.command);
    if (request.isFanout) {
      await this.#tellDeciders(request, whole);
      return;
    }
    const redacted = pendingFrame(request, withoutSecrets(request.command));
    await this.#hub.router.sendEach(request.workerId, async (ws, role) => {
      if (onlyWatches(ws)) {
        return undefined;
      }
      return (await this.#decides(ws, role, request)) ? whole : redacted;
    });
  }

  /** Show a browser that has just connected what waits there, if it can decide. */
  async show(workerId: string, peer: BrowserPeer, role: BrowserRole): Promise<void> {
    for (const listed of this.#hub.approvals.pending()) {
      // It may have been decided while the one before it was sent, and the
      // admin was told so then.
      const concerned = listed.workerId === workerId || listed.workerIds?.includes(workerId);
      if (
        concerned &&
        (await this.#decides(peer, role, listed)) &&
        this.#hub.approvals.get(listed.id)?.status === "pending"
      ) {
        await peer.sendText(pendingFrame(listed, listed.command));
      }
    }
  }

  /**
   * Decide a command that waits, and type it if it is approved.
   *
   * Once: whoever comes second, or too late, is told that it is not pending. It
   * is typed under the ownership it was submitted under, or not at all.
   *
   * @param reason Why it was rejected, for whoever typed it to read.
   */
  async resolve(workerId: string, requestId: string, approved: boolean, reason?: string): Promise<ApprovalOutcome> {
    const { approvals } = this.#hub;
    const request = approvals.get(requestId);
    if (request === undefined) {
      return { delivered: false, detail: "approval_not_found" };
    }
    if (request.workerId !== workerId) {
      return { delivered: false, detail: "approval_mismatch" };
    }
    if (!approvals.claim(requestId, approved ? "resolving" : "rejected", request.revision)) {
      await approvals.notifyExpired();
      return { delivered: false, detail: "approval_not_pending" };
    }
    if (!approved) {
      this.fanOuts?.forget(request);
      this.#letGo(request);
      if (!request.isFanout) {
        const line = encodeTerminalData(rejection(request.command, reason));
        await this.#hub.router.sendEach(workerId, (ws) => (onlyWatches(ws) ? undefined : line));
      }
      await this.#publish(request, "rejected");
      return { delivered: true };
    }
    let result: ApprovalOutcome & { failed?: string[] };
    try {
      result = await this.#deliver(request);
    } catch (error) {
      approvals.finalize(requestId, "refused", request.revision);
      this.#letGo(request);
      throw error;
    }
    const { failed, ...outcome } = result;
    const name = outcome.delivered ? "approved" : "refused";
    approvals.finalize(requestId, name, request.revision);
    await this.#publish(request, name, outcome.detail);
    // The other sessions of a group are not the business of whoever reads the
    // events of one. The admin who decided is told which of them failed.
    return failed === undefined ? outcome : { ...outcome, detail: `${outcome.detail}:${failed.join(",")}` };
  }

  /** Nobody decided in time. */
  async expire(request: StoredApprovalRequest): Promise<void> {
    this.fanOuts?.forget(request);
    this.#letGo(request);
    await this.#publish(request, "timeout", "expired");
  }

  /** Type what was approved, through whatever it was submitted through. */
  async #deliver(request: StoredApprovalRequest): Promise<ApprovalOutcome & { failed?: string[] }> {
    if (request.isFanout) {
      return this.#deliverFanOut(request);
    }
    if (request.restHijackId !== undefined) {
      const detail = await this.#hub.typeThroughLease(request.workerId, request.restHijackId, request.command);
      this.#letGo(request);
      return { delivered: detail === undefined, detail };
    }
    const { originBrowser, ownershipGeneration } = request;
    if (originBrowser === undefined || ownershipGeneration === undefined) {
      return { delivered: false, detail: "invalid_owner" };
    }
    return this.#deliverAndReplay(request, originBrowser as BrowserPeer, ownershipGeneration);
  }

  /** Type a browser's command, and then what it typed while that waited. */
  async #deliverAndReplay(
    { workerId, command }: StoredApprovalRequest,
    peer: BrowserPeer,
    generation: number,
  ): Promise<ApprovalOutcome> {
    const hub = this.#hub;
    const refused = await hub.sendTyped(workerId, command, peer, generation);
    if (refused !== undefined) {
      hub.heldInput.free(peer);
      return { delivered: false, detail: refused };
    }
    let detail: string | undefined;
    for (let typed = hub.heldInput.take(peer); typed !== undefined; typed = hub.heldInput.take(peer)) {
      const became = await typeFromBrowser({ hub, workerId, peer }, typed, generation);
      if (became === "held") {
        // The browser goes on waiting, for the next decision.
        return { delivered: true, detail: "replay_pending" };
      }
      detail = REPLAY_DETAILS[became] ?? detail;
      if (detail === "replay_failed") {
        break;
      }
    }
    hub.heldInput.free(peer);
    return { delivered: true, detail };
  }

  async #deliverFanOut(request: StoredApprovalRequest): Promise<ApprovalOutcome & { failed?: string[] }> {
    if (this.fanOuts === undefined) {
      return { delivered: false, detail: "fanout_controller_unavailable" };
    }
    const result = await this.fanOuts.releaseApprovedCommand(request.id, request.revision);
    if (result === undefined) {
      return { delivered: false, detail: "fanout_approval_not_pending" };
    }
    if (result.error) {
      return { delivered: false, detail: `fanout_error:${result.error}` };
    }
    const reached = result.results.some((row) => row.ok);
    if (result.failedSessions.length > 0) {
      const detail = reached ? "fanout_partial_failure" : "fanout_delivery_failed";
      return { delivered: reached, detail, failed: result.failedSessions };
    }
    return reached ? { delivered: true } : { delivered: false, detail: "fanout_no_targets" };
  }

  /** Whoever waited for `request` may type again. What it typed meanwhile is dropped with the command. */
  #letGo({ id, workerId, originBrowser }: StoredApprovalRequest): void {
    if (originBrowser !== undefined) {
      this.#hub.heldInput.free(originBrowser);
    }
    const lease = this.#hub.registry.get(workerId)?.hijackSession;
    if (lease?.awaitingApproval === id) {
      lease.awaitingApproval = undefined;
    }
  }

  /** Say how it ended, to the browsers and in the events of each session it was about. */
  async #publish(request: StoredApprovalRequest, outcome: string, detail: string | null = null): Promise<void> {
    const told = { request_id: request.id, outcome, detail };
    const frame = encodeControlFrame({ type: "approval_resolved", ...told });
    if (request.isFanout) {
      await this.#tellDeciders(request, frame);
    } else {
      await this.#hub.router.sendEach(request.workerId, (ws) => (onlyWatches(ws) ? undefined : frame));
    }
    for (const workerId of request.isFanout ? sessionsOf(request) : [request.workerId]) {
      await this.#hub.appendEvent(workerId, "approval_resolved", told);
    }
  }

  /**
   * Whether a command waits for `admin`: the sessions it is for are of their tenant.
   *
   * A session that is gone counts for nothing, and when none is left only an
   * admin of the whole server decides.
   */
  async isForAdmin(admin: ServerPrincipal, request: StoredApprovalRequest): Promise<boolean> {
    const named = request.isFanout ? sessionsOf(request) : [request.workerId];
    const there = named.map((workerId) => this.#hub.sessionOf(workerId)).filter((one) => one !== undefined);
    for (const session of there) {
      if (!(await this.#hub.authorization.belongs(admin, session))) {
        return false;
      }
    }
    return there.length > 0 || admin.tenant_id === null;
  }

  /**
   * Whether a browser may decide about a held command, in the role it has in its session.
   *
   * As the approval routes have it: an admin of the one session, by a share
   * link say, is not one of them.
   */
  async #decides(ws: Connection, role: BrowserRole, request: StoredApprovalRequest): Promise<boolean> {
    const { principal } = ws as BrowserPeer;
    return (
      role === "admin" &&
      (await this.#hub.authorization.isAdmin(principal)) &&
      (await this.isForAdmin(principal, request))
    );
  }

  async #tellDeciders(request: StoredApprovalRequest, frame: string): Promise<void> {
    for (const workerId of sessionsOf(request)) {
      await this.#hub.router.sendEach(workerId, async (ws, role) =>
        (await this.#decides(ws, role, request)) ? frame : undefined,
      );
    }
  }
}

/** The sessions of a fan-out command, which always names them. */
function sessionsOf({ workerIds }: StoredApprovalRequest): readonly string[] {
  return workerIds as readonly string[];
}

function pendingFrame({ id, expiresAt }: StoredApprovalRequest, command: string): string {
  return encodeControlFrame({ type: "approval_pending", command, request_id: id, expires_at: expiresAt });
}

/** The line a terminal shows for a command that was rejected, in the terminal's own colours. */
function rejection(command: string, reason: string | undefined): string {
  const why = reason ? ` \x1b[33mReason: ${reason}\x1b[0m` : "";
  return `\r\x1b[31m[REJECTED] Command '${withoutSecrets(pyStrip(command))}' blocked by Admin.\x1b[0m${why}\r`;
}
