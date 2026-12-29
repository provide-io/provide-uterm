//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Groups of sessions, and one command for all of a group, over HTTP and over a browser's socket. */

import { identityOf } from "../auth/tenancy.ts";
import {
  createFanoutRoutes,
  type FanoutRequest,
  type FanoutRoutes,
  type RouteResponse,
  resultFields,
  sentRecord,
  UnusableBodyError,
} from "../fanout/index.ts";
import { auditEvent } from "./audit-event.ts";
import { fanOutControllerOf, sessionReader } from "./fanout-controller.ts";
import type { AppServices, FeatureRoute, ServerFeature } from "./feature.ts";
import { jsonObject } from "./request-body.ts";
import type { SessionDefinition } from "./session-status.ts";
import type { BrowserMessageHook } from "./ws/browser-socket.ts";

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
        controller: fanOutControllerOf(app),
        registry: { getDefinition: async (workerId) => app.registry.definition(workerId) },
        authz: {
          isAdmin: (principal) => app.hub.authorization.isAdmin(principal),
          canReadSession: sessionReader(app),
          canKnowOf: (principal, session) => app.hub.authorization.canKnowOf(principal, session as SessionDefinition),
        },
        audit: (action, { detail }) => auditEvent(app, call, action, "", detail),
        now: app.clock,
      });
      const { principal, params, request } = call;
      const sent = method === "POST" ? await jsonObject(request) : undefined;
      // Refused once the group is known to be the caller's.
      const body =
        sent instanceof Response ? new UnusableBodyError((await sent.json()).detail as string, sent.status) : sent;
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
    const { group_id: groupId = "", data } = message as { group_id?: string; data?: string };
    const controller = fanOutControllerOf(app);
    // A group that is not theirs is not mentioned, as one that is not there.
    if ((await controller.getGroup(groupId, identityOf(peer.principal))) === undefined) {
      return true;
    }
    if (data === undefined) {
      await peer.complain("data is required");
    } else {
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
