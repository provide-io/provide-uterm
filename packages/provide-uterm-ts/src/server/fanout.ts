//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Groups of sessions, and one command for all of a group, over HTTP and over a browser's socket. */

import {
  createFanoutRoutes,
  FanOutController,
  type FanoutRequest,
  type FanoutRoutes,
  type RouteResponse,
  resultFields,
  sentRecord,
} from "../fanout/index.ts";
import { auditEvent } from "./audit-event.ts";
import { type AuthorizablePrincipal, isAdmin } from "./authorization.ts";
import { SessionFanOutHub } from "./fanout-hub.ts";
import { WebhookFanOutPolicyGate } from "./fanout-policy.ts";
import { type AppServices, type FeatureRoute, perApp, type RouteCall, type ServerFeature } from "./feature.ts";
import { policyWebhookOf } from "./policy-webhook.ts";
import { jsonBody } from "./request-body.ts";
import { mayRead } from "./session-access.ts";
import type { SessionDefinition } from "./session-status.ts";
import type { BrowserMessageHook } from "./ws/browser-socket.ts";

/** Whether `principal`, whom the server knows, may read `session`. */
const reads = (app: AppServices) => async (principal: AuthorizablePrincipal, session: unknown) =>
  mayRead(app, principal as RouteCall["principal"], session as SessionDefinition);

/** What sends to the groups of an application, and keeps them. */
const controllerOf = perApp((app) => {
  const webhook = policyWebhookOf(app.config, app.now);
  const hub = new SessionFanOutHub(app.hub);
  const controller = new FanOutController({
    hub,
    now: app.clock,
    isGlobalAdmin: async (principal) => isAdmin(principal),
    resolveSession: async (workerId) => app.registry.definition(workerId),
    canReadSession: reads(app),
    allowUnknownMembers: app.config.fanout_allow_unknown_members as boolean,
    ...(webhook === undefined ? {} : { policyGate: new WebhookFanOutPolicyGate(webhook) }),
  });
  hub.serve(controller);
  return controller;
});

/** One route, answered by what `pick` takes of the handlers. */
function route(
  method: FeatureRoute["method"],
  path: string,
  pick: (routes: FanoutRoutes) => (request: FanoutRequest, groupId: string) => Promise<RouteResponse>,
): FeatureRoute {
  return {
    method,
    template: `/api/fanout/groups${path}`,
    async handle(app, call) {
      const routes = createFanoutRoutes({
        controller: controllerOf(app),
        registry: { getDefinition: async (workerId) => app.registry.definition(workerId) },
        authz: { isAdmin: async (principal) => isAdmin(principal), canReadSession: reads(app) },
        audit: (action, { detail }) => auditEvent(app, call, action, "", detail),
        now: app.clock,
      });
      const { principal, params, request } = call;
      const body = method === "POST" ? await jsonBody(request) : undefined;
      const answer = await pick(routes)({ principal, body }, params.group_id ?? "");
      return answer.status === 204
        ? new Response(null, { status: 204 })
        : Response.json(answer.body, { status: answer.status });
    },
  };
}

/** `fanout_send`, from a browser that may send to groups and said what in text. */
const sendFromBrowser =
  (app: AppServices): BrowserMessageHook =>
  async ({ peer }, message) => {
    if (message.type !== "fanout_send") {
      return false;
    }
    const { group_id: groupId = "", data = "" } = message as { group_id?: string; data?: string };
    const controller = controllerOf(app);
    // A group that is not theirs is not mentioned, as one that is not there.
    if ((await controller.getGroup(groupId, peer.principal.subject_id)) !== undefined) {
      const result = await controller.send(groupId, data, peer.principal);
      auditEvent(app, peer, "fanout.send", "", sentRecord(result, data));
      await peer.tell({ type: "fanout_result", ...resultFields(result) });
    }
    return true;
  };

export const FANOUT: ServerFeature = {
  routes: [
    route("POST", "", (routes) => routes.createGroup),
    route("GET", "", (routes) => routes.listGroups),
    route("DELETE", "/{group_id}", (routes) => routes.deleteGroup),
    route("POST", "/{group_id}/send", (routes) => routes.sendToGroup),
    route("POST", "/{group_id}/grants", (routes) => routes.grantAccess),
  ],
  install(app) {
    app.hub.browserMessageHooks.push(sendFromBrowser(app));
  },
};
