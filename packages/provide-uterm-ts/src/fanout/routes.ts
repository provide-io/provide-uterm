//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * REST routes for the fan-out feature.
 *
 * Port of the Python module `provide.uterm.server.bridge.fanout._routes`.
 *
 * Fan-out is one command typed at many production sessions at once, so this
 * surface is where the blast radius is decided:
 *
 * - A group may only contain sessions the creator can already read, checked
 *   per session at creation time. Otherwise a group is a way to reach
 *   sessions the caller was never allowed to see.
 * - Only the creator may delete a group or grant access to it. Being able to
 *   *send* to a group is not being able to hand it to somebody else.
 * - The status codes are the contract: 404 before 403, so a caller cannot
 *   probe for groups it has no part in.
 */

import { PromptRegexError } from "../hub/index.ts";
import type { AuthorizablePrincipal } from "../server/authorization.ts";
import { FanOutGroupRejectedError } from "./controller.ts";
import { type FanOutGroup, type FanOutMode, type FanOutResult, fanOutGroup } from "./models.ts";

/** A request, as much of one as these handlers read. */
export interface FanoutRequest {
  /** Who is asking. */
  principal?: AuthorizablePrincipal | undefined;
  /** The parsed JSON body, when the route takes one. */
  body?: unknown;
}

/** What a handler answers with. */
export interface RouteResponse {
  /** HTTP status. */
  status: number;
  /** The JSON body, null where there is nothing to say. */
  body?: unknown;
}

/** The controller surface the routes drive. */
export interface FanoutRoutesController {
  /** Whether every authorizer the controller needs is wired. */
  readonly authorizationReady: boolean;
  /** Whether dormant unknown members may be admitted at group creation. */
  readonly allowUnknownMembers: boolean;
  /** Register a group and return its identifier. */
  createGroup(group: FanOutGroup, principal: string): Promise<string>;
  /** The groups the caller may see. */
  listGroups(principal: string): Promise<FanOutGroup[]>;
  /** One group, if the caller may see it. */
  getGroup(groupId: string, principal: string): Promise<FanOutGroup | undefined>;
  /** Forget a group. */
  deleteGroup(groupId: string, principal: string): Promise<void>;
  /** Let another principal use a group. */
  grantAccess(groupId: string, grantee: string, principal: string): Promise<void>;
  /** Broadcast to a group. */
  send(
    groupId: string,
    data: string,
    principal: AuthorizablePrincipal,
    options: {
      quiesceMs?: number | undefined;
      maxResponseMs?: number | undefined;
    },
  ): Promise<FanOutResult>;
}

/** What the routes need to answer a request. */
export interface FanoutRoutesOptions {
  /** Absent means the feature is switched off, and every route answers 501. */
  controller?: FanoutRoutesController | undefined;
  /** Where a session's definition is looked up, to tell unknown from forbidden. */
  registry: { getDefinition(workerId: string): Promise<unknown> };
  /** The server's authorizer: who is an administrator, and what they may read. */
  authz: {
    /** Whether the caller is a global administrator. */
    isAdmin(principal: AuthorizablePrincipal): Promise<boolean>;
    /** Whether the caller may read the session `definition` describes. */
    canReadSession(principal: AuthorizablePrincipal, definition: unknown): Promise<boolean>;
  };
  /** Where changes are recorded. Optional: a deployment may have no sink. */
  audit?: (event: string, record: { principal: string; detail: Record<string, unknown> }) => void;
  /** Wall clock in seconds. */
  now?: () => number;
  /** Identifier source for new groups. */
  newId?: () => string;
}

/** The handlers, one per route. */
export interface FanoutRoutes {
  /** `POST /api/fanout/groups` */
  createGroup(request: FanoutRequest): Promise<RouteResponse>;
  /** `GET /api/fanout/groups` */
  listGroups(request: FanoutRequest): Promise<RouteResponse>;
  /** `DELETE /api/fanout/groups/{group_id}` */
  deleteGroup(request: FanoutRequest, groupId: string): Promise<RouteResponse>;
  /** `POST /api/fanout/groups/{group_id}/send` */
  sendToGroup(request: FanoutRequest, groupId: string): Promise<RouteResponse>;
  /** `POST /api/fanout/groups/{group_id}/grants` */
  grantAccess(request: FanoutRequest, groupId: string): Promise<RouteResponse>;
}

/** The paths these handlers serve — the contract clients are written against. */
export const FANOUT_ROUTE_PATHS: readonly string[] = [
  "DELETE /api/fanout/groups/{group_id}",
  "GET /api/fanout/groups",
  "POST /api/fanout/groups",
  "POST /api/fanout/groups/{group_id}/grants",
  "POST /api/fanout/groups/{group_id}/send",
];

/** How much of a command reaches the audit record. */
const AUDIT_COMMAND_CHARS = 120;

/** How long a generated group identifier is. */
const GROUP_ID_CHARS = 32;

/** Group defaults, applied when the body leaves a field out. */
const DEFAULTS = {
  mode: "parallel" as FanOutMode,
  stopOnFirstError: false,
  quiesceMs: 500,
  maxResponseMs: 10_000,
  divergenceThreshold: 0.8,
};

/** The request body, which must be a JSON object; anything else is a 422. */
function jsonObject(body: unknown): Record<string, unknown> | undefined {
  return typeof body === "object" && body !== null && !Array.isArray(body)
    ? (body as Record<string, unknown>)
    : undefined;
}

/** A body's field, when it is of the expected shape. */
function field<T>(body: Record<string, unknown>, name: string, guard: (value: unknown) => value is T): T | undefined {
  const value = body[name];
  return guard(value) ? value : undefined;
}

/** Whether a value is a string. */
function isString(value: unknown): value is string {
  return typeof value === "string";
}

/** Whether a value is a number. */
function isNumber(value: unknown): value is number {
  return typeof value === "number";
}

/** Whether a value is a boolean. */
function isBoolean(value: unknown): value is boolean {
  return typeof value === "boolean";
}

/** Whether a value is an array of strings. */
function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every(isString);
}

/** A hex identifier, the shape the reference's `uuid4().hex` produces. */
function randomId(): string {
  let out = "";
  while (out.length < GROUP_ID_CHARS) {
    out += Math.floor(Math.random() * 0x10000)
      .toString(16)
      .padStart(4, "0");
  }
  return out.slice(0, GROUP_ID_CHARS);
}

/** A refusal, in the reference's shape. */
function refusal(status: number, message: string): RouteResponse {
  return { status, body: { error: message } };
}

/** The refusal of a body that cannot be used, in the shape of the reference's framework. */
function unusable(detail: string): RouteResponse {
  return { status: 422, body: { detail } };
}

/** What a body that is not a JSON object is refused with. */
const NOT_AN_OBJECT = unusable("request body must be a JSON object");

/** What a body that names its members as anything but a list of strings is refused with. */
const NOT_WORKER_IDS = unusable("worker_ids must be a list of strings");

/** What a body whose input is not text is refused with. */
const NOT_DATA = unusable("data must be a string");

/** Build the fan-out route handlers. */
export function createFanoutRoutes(options: FanoutRoutesOptions): FanoutRoutes {
  const now = options.now ?? (() => Date.now() / 1000);
  const newId = options.newId ?? randomId;
  const audit = options.audit;

  /**
   * The controller, or the response to send instead.
   *
   * A 501 rather than a 500 is the difference between "not built" and
   * "broken", and a client can act on the first.
   */
  const controller = (): FanoutRoutesController | RouteResponse =>
    options.controller ?? { status: 501, body: { detail: "fan-out feature is not enabled" } };

  /** Whether the disabled response came back instead of a controller. */
  const isDisabled = (candidate: FanoutRoutesController | RouteResponse): candidate is RouteResponse =>
    (candidate as RouteResponse).status !== undefined;

  /** Record a change, where there is somewhere to record it. */
  const record = (event: string, principal: string, detail: Record<string, unknown>): void => {
    audit?.(event, { principal, detail });
  };

  const authorize = async (request: FanoutRequest): Promise<AuthorizablePrincipal | RouteResponse> => {
    const principal = request.principal;
    if (principal === undefined || principal.subject_id === "anonymous") {
      return refusal(401, "authentication required");
    }
    try {
      if (!(await options.authz.isAdmin(principal))) {
        return refusal(403, "global admin role required");
      }
    } catch {
      return refusal(403, "global admin role required");
    }
    return principal;
  };

  const isRefusal = (candidate: AuthorizablePrincipal | RouteResponse): candidate is RouteResponse =>
    (candidate as RouteResponse).status !== undefined;

  return {
    async createGroup(request: FanoutRequest): Promise<RouteResponse> {
      const authorized = await authorize(request);
      if (isRefusal(authorized)) {
        return authorized;
      }
      const ctrl = controller();
      if (isDisabled(ctrl)) {
        return ctrl;
      }
      const principal = authorized.subject_id;
      const body = jsonObject(request.body);
      if (body === undefined) {
        return NOT_AN_OBJECT;
      }
      // Left out is no members; given as something else is a mistake, and not
      // a group without members.
      const { worker_ids: workerIds = [] } = body;
      if (!isStringArray(workerIds)) {
        return NOT_WORKER_IDS;
      }
      const name = field(body, "name", isString) ?? "";

      // A controller that cannot judge access does not get to admit members
      // on the strength of the checks that remain.
      if (!ctrl.authorizationReady) {
        return refusal(403, "fan-out authorization is unavailable");
      }

      // Each member is judged from ONE resolution, in the order the caller
      // gave them, and read access is checked against that same definition.
      // Resolving twice — once to decide access and again to decide whether
      // the member exists — lets a session the caller may not read be filed as
      // merely unknown and admitted by the dormant-member opt-in. Access is
      // the routes' own authorizer's answer about the routes' own registry's
      // definition, so a controller wired to a wider view cannot widen what a
      // group may reach.
      //
      // Strict by default: a member that is not registered needs the explicit
      // dormant-member opt-in, and a member that is registered always needs
      // current read access, opt-in or not.
      for (const workerId of workerIds) {
        const definition = await options.registry.getDefinition(workerId);
        if (definition === undefined || definition === null) {
          if (!ctrl.allowUnknownMembers) {
            return refusal(400, `unknown fan-out session: ${workerId}`);
          }
          continue;
        }
        if (!(await options.authz.canReadSession(authorized, definition))) {
          return refusal(403, `forbidden: no read access to session ${workerId}`);
        }
      }

      const errorPattern = field(body, "error_pattern", isString);
      const group = fanOutGroup({
        groupId: newId(),
        name,
        workerIds: [...workerIds],
        createdBy: principal,
        createdAt: now(),
        mode: (field(body, "mode", isString) ?? DEFAULTS.mode) as FanOutMode,
        stopOnFirstError: field(body, "stop_on_first_error", isBoolean) ?? DEFAULTS.stopOnFirstError,
        ...(errorPattern === undefined ? {} : { errorPattern }),
        quiesceMs: field(body, "quiesce_ms", isNumber) ?? DEFAULTS.quiesceMs,
        maxResponseMs: field(body, "max_response_ms", isNumber) ?? DEFAULTS.maxResponseMs,
        divergenceThreshold: field(body, "divergence_threshold", isNumber) ?? DEFAULTS.divergenceThreshold,
      });

      let groupId: string;
      try {
        groupId = await ctrl.createGroup(group, principal);
      } catch (thrown) {
        // Only the two refusals written for the caller are a 400 carrying
        // their message, as in the reference. Anything else — a bug in the
        // controller, a store's failure — is a server fault: echoing it would
        // hand the caller internal detail and send them looking at their own
        // request.
        if (thrown instanceof FanOutGroupRejectedError || thrown instanceof PromptRegexError) {
          return refusal(400, thrown.message);
        }
        throw thrown;
      }
      record("fanout.create_group", principal, { group_id: groupId, name });
      return { status: 200, body: { group_id: groupId, name, session_count: workerIds.length } };
    },

    async listGroups(request: FanoutRequest): Promise<RouteResponse> {
      const authorized = await authorize(request);
      if (isRefusal(authorized)) {
        return authorized;
      }
      const ctrl = controller();
      if (isDisabled(ctrl)) {
        return ctrl;
      }
      const groups = await ctrl.listGroups(authorized.subject_id);
      // Summary fields only: the full record carries grants and thresholds,
      // which a listing has no reason to hand out.
      return {
        status: 200,
        body: groups.map((group) => ({
          group_id: group.groupId,
          name: group.name,
          session_count: group.workerIds.length,
          mode: group.mode,
        })),
      };
    },

    async deleteGroup(request: FanoutRequest, groupId: string): Promise<RouteResponse> {
      const authorized = await authorize(request);
      if (isRefusal(authorized)) {
        return authorized;
      }
      const ctrl = controller();
      if (isDisabled(ctrl)) {
        return ctrl;
      }
      const principal = authorized.subject_id;
      // Looked up *as the caller*: an access-aware controller hides a group
      // the caller has no part in, so it comes back absent and the 403 below
      // is never reached. Swapping the two checks here changes nothing on its
      // own — that lookup is what makes the 404 real.
      const existing = await ctrl.getGroup(groupId, principal);
      if (existing === undefined) {
        return refusal(404, "group not found");
      }
      if (existing.createdBy !== principal) {
        return refusal(403, "only the group creator can delete it");
      }
      await ctrl.deleteGroup(groupId, principal);
      record("fanout.delete_group", principal, { group_id: groupId });
      return { status: 204, body: null };
    },

    async sendToGroup(request: FanoutRequest, groupId: string): Promise<RouteResponse> {
      const authorized = await authorize(request);
      if (isRefusal(authorized)) {
        return authorized;
      }
      const ctrl = controller();
      if (isDisabled(ctrl)) {
        return ctrl;
      }
      const principal = authorized.subject_id;
      const existing = await ctrl.getGroup(groupId, principal);
      if (existing === undefined) {
        return refusal(404, "group not found");
      }
      const body = jsonObject(request.body);
      if (body === undefined) {
        return NOT_AN_OBJECT;
      }
      const { data = "" } = body;
      if (!isString(data)) {
        return NOT_DATA;
      }
      // Left unset rather than defaulted: unset means "use the group's own",
      // which is not the same as zero.
      const result = await ctrl.send(groupId, data, authorized, {
        quiesceMs: field(body, "quiesce_ms", isNumber),
        maxResponseMs: field(body, "max_response_ms", isNumber),
      });
      record("fanout.send", principal, {
        group_id: groupId,
        send_id: result.sendId,
        // The audit trail is not a transcript: a pasted script would bury the
        // events either side of it.
        command: data.slice(0, AUDIT_COMMAND_CHARS),
      });
      return {
        status: 200,
        body: {
          group_id: result.groupId,
          send_id: result.sendId,
          command: result.command,
          sent_at: result.sentAt,
          results: result.results.map((session) => ({
            worker_id: session.workerId,
            ok: session.ok,
            output_delta: session.outputDelta ?? null,
            elapsed_ms: session.elapsedMs,
            divergent: session.divergent,
          })),
          divergent_sessions: result.divergentSessions,
          failed_sessions: result.failedSessions,
          error: result.error,
          approval_required: result.approvalRequired,
          approval_id: result.approvalId,
        },
      };
    },

    async grantAccess(request: FanoutRequest, groupId: string): Promise<RouteResponse> {
      const authorized = await authorize(request);
      if (isRefusal(authorized)) {
        return authorized;
      }
      const ctrl = controller();
      if (isDisabled(ctrl)) {
        return ctrl;
      }
      const principal = authorized.subject_id;
      const existing = await ctrl.getGroup(groupId, principal);
      if (existing === undefined) {
        return refusal(404, "group not found");
      }
      if (existing.createdBy !== principal) {
        return refusal(403, "only the group creator can grant access");
      }
      const body = jsonObject(request.body);
      if (body === undefined) {
        return NOT_AN_OBJECT;
      }
      const grantee = field(body, "grantee", isString) ?? "";
      await ctrl.grantAccess(groupId, grantee, principal);
      record("fanout.grant_access", principal, { group_id: groupId, grantee });
      return { status: 204, body: null };
    },
  };
}
