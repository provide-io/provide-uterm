//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The routes that hand out API keys, list them and take them back: `/api/keys`.
 *
 * Port of the Python module `provide.uterm.server.routes.api_keys`. A key belongs
 * to the tenant of the admin who asked for it, and that admin sees and revokes no
 * other tenant's. Nobody can name the tenant: it would be a way around that.
 */

import { pyStr, pyStrip } from "../pycompat/index.ts";
import type { ApiKey } from "../serverauth/index.ts";
import { KNOWN_ROLES } from "../serverauth/index.ts";
import { auditEvent } from "./audit-event.ts";
import {
  type AppServices,
  type FeatureRoute,
  type RouteCall,
  refusal,
  type ServerFeature,
  settingsOf,
} from "./feature.ts";
import { visitsOf } from "./open-doors.ts";
import { jsonObject, wholeNumber } from "./request-body.ts";
import { tenantNamed } from "./session-access.ts";

/** The shortest life a key may have, in seconds. */
const MIN_LIFETIME_S = 60;

/** Handle a request about keys, or refuse it: only an admin's, and only where there are keys. */
function forAdmins(handle: FeatureRoute["handle"]): FeatureRoute["handle"] {
  return async (app, call) => {
    if (!(await app.hub.authorization.isAdmin(call.principal))) {
      return refusal(403, "admin role required");
    }
    return settingsOf(app, "auth").api_keys_enabled === true
      ? handle(app, call)
      : refusal(403, "API key management is disabled");
  };
}

/** What a key is shown as, without its history. */
const shown = ({ keyId, name, tenantId, scopes, createdAt, expiresAt }: ApiKey) => ({
  key_id: keyId,
  name,
  tenant_id: tenantId,
  scopes: [...scopes].sort(),
  created_at: createdAt,
  expires_at: expiresAt ?? null,
});

/** The scopes a body asks for, or the refusal. */
function scopesIn(body: Readonly<Record<string, unknown>>): string[] | Response {
  if (!("scopes" in body)) {
    return refusal(422, "scopes is required");
  }
  if (!Array.isArray(body.scopes)) {
    return refusal(422, "scopes must be a list of role scopes");
  }
  const scopes = [...new Set(body.scopes.map((scope) => pyStrip(pyStr(scope))).filter((scope) => scope !== ""))];
  if (scopes.length === 0) {
    return refusal(422, "scopes must include at least one role scope");
  }
  const invalid = scopes.filter((scope) => !KNOWN_ROLES.includes(scope)).sort();
  return invalid.length === 0
    ? scopes
    : refusal(422, `invalid role scopes: ${invalid.join(", ")} (allowed: admin, operator, viewer)`);
}

async function create(app: AppServices, call: RouteCall): Promise<Response> {
  const body = await jsonObject(call.request);
  if (body instanceof Response) {
    return body;
  }
  const name = pyStrip(pyStr("name" in body ? body.name : ""));
  if (name === "") {
    return refusal(422, "name is required");
  }
  const scopes = scopesIn(body);
  if (scopes instanceof Response) {
    return scopes;
  }
  const named = tenantNamed(body);
  if (named !== undefined) {
    return named;
  }
  const expiresInS = wholeNumber(body, "expires_in_s");
  if (expiresInS instanceof Response) {
    return expiresInS;
  }
  if ((expiresInS ?? MIN_LIFETIME_S) < MIN_LIFETIME_S) {
    return refusal(422, `expires_in_s must be >= ${MIN_LIFETIME_S}`);
  }
  const { tenant_id: tenant } = call.principal;
  if (!tenant) {
    // One without a tenant would log in nowhere.
    return refusal(403, "an API key belongs to the tenant of whoever creates it, and this login has no tenant");
  }
  const [key, record] = app.apiKeys.createForTenant(tenant, name, { scopes, expiresInS });
  auditEvent(app, call, "api_key.create", "", { key_id: record.keyId, name, tenant_id: record.tenantId });
  return Response.json({ key, ...shown(record) });
}

async function list(app: AppServices, { principal }: RouteCall): Promise<Response> {
  const { tenant_id: tenant } = principal;
  const keys = tenant ? app.apiKeys.listKeysForTenant(tenant) : app.apiKeys.listKeys();
  return Response.json(
    keys.map((key) => ({ ...shown(key), last_used_at: key.lastUsedAt ?? null, revoked: key.revoked })),
  );
}

async function revoke(app: AppServices, call: RouteCall): Promise<Response> {
  const keyId = call.params.key_id as string;
  const { tenant_id: tenant } = call.principal;
  if (!(tenant ? app.apiKeys.revokeForTenant(keyId, tenant) : app.apiKeys.revoke(keyId))) {
    return refusal(404, `unknown key: ${keyId}`);
  }
  visitsOf(app).rightWithdrawn();
  auditEvent(app, call, "api_key.revoke", "", { key_id: keyId, tenant_id: app.apiKeys.tenantOf(keyId) });
  return Response.json({ ok: true, key_id: keyId });
}

/** The API keys. */
export const API_KEYS: ServerFeature = {
  routes: [
    { method: "POST", template: "/api/keys", handle: forAdmins(create) },
    { method: "GET", template: "/api/keys", handle: forAdmins(list) },
    { method: "DELETE", template: "/api/keys/{key_id}", handle: forAdmins(revoke) },
  ],
};
