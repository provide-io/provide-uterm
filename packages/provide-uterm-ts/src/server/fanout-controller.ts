//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What sends to the groups of an application, and who may be sent to. */

import { FanOutController } from "../fanout/index.ts";
import type { AuthorizablePrincipal } from "./authorization.ts";
import { SessionFanOutHub } from "./fanout-hub.ts";
import { WebhookFanOutPolicyGate } from "./fanout-policy.ts";
import { type AppServices, perApp, type RouteCall } from "./feature.ts";
import { policyWebhookOf } from "./policy-webhook.ts";
import { mayRead } from "./session-access.ts";
import type { SessionDefinition } from "./session-status.ts";

/** Whether somebody the server knows may type into one of its sessions with others, which whoever only watches may not. */
export const sessionReader = (app: AppServices) => async (principal: AuthorizablePrincipal, session: unknown) =>
  (await app.hub.authorization.belongs(principal, session as SessionDefinition)) &&
  mayRead(app, principal as RouteCall["principal"], session as SessionDefinition);

/** The controller of an application, which keeps its groups. */
export const fanOutControllerOf = perApp((app) => {
  const webhook = policyWebhookOf(app.config, app.now);
  const hub = new SessionFanOutHub(app.hub);
  const controller = new FanOutController({
    hub,
    now: app.clock,
    isGlobalAdmin: (principal) => app.hub.authorization.isAdmin(principal),
    resolveSession: async (workerId) => app.registry.definition(workerId),
    canReadSession: sessionReader(app),
    allowUnknownMembers: app.config.fanout_allow_unknown_members as boolean,
    ...(webhook === undefined ? {} : { policyGate: new WebhookFanOutPolicyGate(webhook) }),
  });
  hub.serve(controller);
  return controller;
});
