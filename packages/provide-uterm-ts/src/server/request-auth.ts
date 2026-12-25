//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who sent a request, whatever it asks for.
 *
 * Port of `_require_authenticated` of the Python module
 * `provide.uterm.server.app.factory_impl`. A request over HTTP is from whoever
 * the identity provider says; an upgrade may be a worker's as well.
 */

import {
  type AuthSettings,
  anonymousPrincipal,
  digestsMatch,
  extractBearerToken,
  type ServerPrincipal,
} from "../serverauth/index.ts";
import { getLogger } from "../telemetry/index.ts";
import { type AppServices, outboundWay } from "./feature.ts";
import { type Caller, type IdentityProvider, LocalIdentity, type LocalIdentitySettings } from "./identity.ts";
import { WebhookIdentity } from "./webhook-identity.ts";

/** The settings a caller is known by. Every other one of `[auth]` has its default when it is not here. */
export interface RequestAuthSettings extends AuthSettings {
  /** What workers connect with. */
  worker_bearer_token?: string | null | undefined;
}

/** The external service that says who callers are, when there is one. */
interface WebhookIdpSettings {
  identity_provider: string;
  webhook_idp_url: string | null;
  webhook_idp_secret: string | null;
  webhook_idp_timeout_s: number;
  webhook_idp_require_signed_response: boolean;
  webhook_idp_require_response_nonce: boolean;
  webhook_idp_forward_headers: readonly string[];
  webhook_idp_forward_cookies: readonly string[];
}

/** Where the workers connect. */
const WORKER_SOCKETS = "/ws/worker/";

function admin(subjectId: string): ServerPrincipal {
  return { ...anonymousPrincipal(), subject_id: subjectId, roles: new Set(["admin"]), scopes: new Set(["*"]) };
}

/** What tells the callers of `app` apart, as its configuration has it. */
export function identityProviderFor(app: Omit<AppServices, "identity">): IdentityProvider {
  const auth = { ...(app.config.auth as LocalIdentitySettings & WebhookIdpSettings), ...app.auth };
  const { audit, apiKeys, clock: now, logger = getLogger("provide.uterm.server.auth") } = app;
  if (auth.identity_provider !== "webhook") {
    return new LocalIdentity({ auth, apiKeys, audit, logger, now, outbound: outboundWay(app) });
  }
  const headers = ["authorization", "x-api-key", auth.principal_header, auth.role_header];
  return new WebhookIdentity({
    ...outboundWay(app),
    // Startup refused one without it.
    url: auth.webhook_idp_url as string,
    secret: auth.webhook_idp_secret,
    timeoutS: auth.webhook_idp_timeout_s,
    requireSignedResponse: auth.webhook_idp_require_signed_response,
    requireResponseNonce: auth.webhook_idp_require_response_nonce,
    forwardHeaders: new Set([...headers, ...auth.webhook_idp_forward_headers].map((name) => name.toLowerCase())),
    forwardCookies: new Set([
      auth.token_cookie,
      auth.principal_cookie,
      auth.role_cookie,
      ...auth.webhook_idp_forward_cookies,
    ]),
    audit,
    logger,
    now,
  });
}

/** Who an upgrade to `path` is from. A worker brings the workers' token, which is no JWT. */
export async function upgradePrincipal(app: AppServices, caller: Caller, path: string): Promise<ServerPrincipal> {
  if (app.testMode === true) {
    return admin("test-admin");
  }
  const expected = app.auth.worker_bearer_token;
  if (expected && path.startsWith(WORKER_SOCKETS) && digestsMatch(extractBearerToken(caller.headers) ?? "", expected)) {
    return admin("worker");
  }
  return app.identity.principal(caller);
}
