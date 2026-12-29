//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The routes that decide a command the input policy holds.
 *
 * Port of `provide.uterm.server.routes.approvals`. The gate is a control of two
 * people: a global admin decides, and never about a command of their own. A
 * command is typed through the lease it was submitted under, or not at all.
 */

import { identityIn, identityOf } from "../auth/tenancy.ts";
import type { StoredApprovalRequest } from "../hub/index.ts";
import type { ServerPrincipal } from "../serverauth/index.ts";
import { type FeatureRoute, refusal, type ServerFeature } from "./feature.ts";
import type { SessionHub } from "./session-hub.ts";

/** What waits for a decision. */
const LIST_PATH = "/api/approvals";

/** Where one is decided. */
const DECISION_PATH = /^\/api\/approvals\/([^/]+)\/(approve|reject)$/;

/** Who is asking, and of which hub. */
export interface ApprovalRouteDeps {
  hub: SessionHub;
  principal: ServerPrincipal;
  authenticated: boolean;
  /** Why a command is rejected, for whoever typed it to read. */
  reason?: string | undefined;
}

/** The name a policy gave a command, which may hold what a path has to escape. */
function decoded(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return segment;
  }
}

/** Answer a request about approvals, or nothing when it is about something else. */
export async function handleApprovalRequest(
  method: string,
  path: string,
  { hub, principal, authenticated, reason }: ApprovalRouteDeps,
): Promise<Response | undefined> {
  const decision = DECISION_PATH.exec(path);
  if (decision === null && path !== LIST_PATH) {
    return undefined;
  }
  const verb = decision === null ? "GET" : "POST";
  if (method !== verb) {
    return refusal(405, "Method Not Allowed", { Allow: verb });
  }
  if (!authenticated) {
    return refusal(401, "authentication required");
  }
  if (!(await hub.authorization.isAdmin(principal))) {
    return refusal(403, "Admin role required");
  }
  if (decision === null) {
    // The sweep comes only now and then, and what ran out of time no longer
    // waits for anybody.
    await hub.approvals.cleanupExpired();
    const theirs: StoredApprovalRequest[] = [];
    for (const held of hub.approvals.pending()) {
      if (await hub.approvalFlow.isForAdmin(principal, held)) {
        theirs.push(held);
      }
    }
    return Response.json(
      theirs.map((held) => ({
        id: held.id,
        worker_id: held.workerId,
        group_id: held.groupId ?? null,
        is_fanout: held.isFanout ?? false,
        submitter_id: held.submitterId,
        submitter_tenant_id: held.submitterTenantId,
        command: held.command,
        status: held.status,
        created_at: held.createdAt,
        expires_at: held.expiresAt,
      })),
    );
  }

  const requestId = decoded(decision[1] as string);
  const approves = decision[2] === "approve";
  const held = hub.approvals.get(requestId);
  if (held === undefined || !(await hub.approvalFlow.isForAdmin(principal, held))) {
    return refusal(404, "Approval request not found");
  }
  if (identityOf(principal) === identityIn(held.submitterTenantId, held.submitterId)) {
    return refusal(403, `Cannot ${decision[2]} your own command`);
  }
  const { delivered, detail } = await hub.approvalFlow.resolve(held.workerId, requestId, approves, reason);
  if (detail === "approval_not_pending") {
    return refusal(400, "Approval request is not pending");
  }
  if (!delivered) {
    return refusal(409, `Approval delivery refused: ${detail}`);
  }
  // The command was typed, and what went wrong after that is worth knowing.
  return Response.json({ status: approves ? "approved" : "rejected", ...(detail == null ? {} : { detail }) });
}

/** A route of these, answered to whoever the server knows. */
function route(method: FeatureRoute["method"], template: string): FeatureRoute {
  return {
    method,
    template,
    async handle({ hub }, { url, principal }) {
      const reason = url.searchParams.get("reason") ?? undefined;
      // Present, because the path is one of these.
      return (await handleApprovalRequest(method, url.pathname, {
        hub,
        principal,
        authenticated: true,
        reason,
      })) as Response;
    },
  };
}

export const APPROVALS: ServerFeature = {
  routes: [
    route("GET", "/api/approvals"),
    route("POST", "/api/approvals/{request_id}/approve"),
    route("POST", "/api/approvals/{request_id}/reject"),
  ],
};
