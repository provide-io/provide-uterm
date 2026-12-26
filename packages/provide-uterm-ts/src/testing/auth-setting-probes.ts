//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a server answers with and without each setting that says who a caller is. */

import type { BootstrappedServer } from "../server/bootstrap.ts";
import { buildWebhookSignature } from "../serverauth/index.ts";
import type { Issuer } from "./issuer.ts";
import { JWT_AUTH, JWT_SECRET } from "./jwt-auth.ts";
import { ask } from "./served.ts";

type Document = Record<string, unknown>;
type Headers_ = Record<string, string>;

/** One setting, and what a server answers without it and with it. */
export interface AuthProbe {
  given?: Document;
  set: Document;
  ask(server: BootstrappedServer): unknown;
  answers: readonly [unknown, unknown];
  /** What the refusal names, where one of them is not started, and that is not the setting. */
  names?: string;
}

/** What a service that says who callers are answers to `question`, at `path`. */
export function idpAnswer(path: string, question: string): { status: number; headers: Headers_; body: string } {
  const { headers, cookies } = JSON.parse(question) as { headers: Headers_; cookies: Headers_ };
  const badge = path === "/idp/badge" ? (headers["x-badge"] ?? cookies.badge) : "ada";
  const body = JSON.stringify({ subject_id: badge, roles: ["admin"] });
  const timestamp = String(Date.now() / 1000);
  const signature = buildWebhookSignature(JWT_SECRET, Buffer.from(body), timestamp);
  return {
    status: path === "/idp/down" ? 503 : 200,
    headers: path === "/idp/signed" ? { "X-Uterm-Timestamp": timestamp, "X-Uterm-Signature": signature } : {},
    body,
  };
}

/** The status `path` answers a caller with these headers. */
const status =
  (headers: Headers_, path = "/api/sessions") =>
  async (server: BootstrappedServer) =>
    (await ask(server, "GET", path, undefined, headers)).status;

/** The tenant of a key that a caller with these headers asks for. Without a tenant there is no key. */
const tenant = (headers: Headers_) => async (server: BootstrappedServer) =>
  (await ask(server, "POST", "/api/keys", { name: "k", scopes: ["viewer"] }, headers)).body.tenant_id;

const auth = (settings: Document): Document => ({ auth: settings });

/**
 * The probes.
 *
 * @param engine Where the services are: `issuer`'s keys at `/jwks`, and what {@link idpAnswer} says under `/idp`.
 * @param token A token of the configured secret with these claims.
 */
export function authProbes(
  engine: () => string,
  issuer: Issuer,
  token: (claims: Document) => string,
): Record<string, () => AuthProbe> {
  const behindProxy = { ...JWT_AUTH, mode: "header", header_mode_acknowledged: true, api_keys_enabled: true };
  const ada = { "X-Uterm-Principal": "ada", "X-Uterm-Role": "admin", "X-Uterm-Tenant": "acme" };
  const cookies = { Cookie: "uterm_principal=ada; uterm_role=admin; uterm_tenant=acme" };
  const renamed = (key: string, askIt: AuthProbe["ask"], answers: AuthProbe["answers"]) => (): AuthProbe => ({
    given: auth(behindProxy),
    set: auth({ [key]: "x-elsewhere" }),
    ask: askIt,
    answers,
  });
  const asksIdp = (path: string, more: Document = {}) => ({
    ...JWT_AUTH,
    identity_provider: "webhook",
    webhook_idp_url: `${engine()}/idp${path}`,
    webhook_idp_require_signed_response: false,
    ...more,
  });
  const badge = { "X-Badge": "ada", Cookie: "badge=ada" };
  const issued = () => {
    const now = Math.trunc(Date.now() / 1000);
    const claims = { sub: "ada", iss: "provide-uterm", aud: "provide-uterm-server", exp: now + 60 };
    return { Authorization: `Bearer ${issuer.token(claims)}` };
  };
  const { jwt_public_key_pem: _none, ...keyless } = { ...JWT_AUTH, jwt_algorithms: ["ES256"] };
  return {
    environment: () => ({
      given: { ...auth(asksIdp("")), server: { host: "0.0.0.0" } },
      set: { environment: "dev" },
      ask: () => "started",
      answers: ["refused", "started"],
    }),
    "auth.principal_header": renamed("principal_header", status(ada), [200, 401]),
    "auth.role_header": renamed("role_header", status(ada, "/api/approvals"), [200, 403]),
    "auth.tenant_header": renamed("tenant_header", tenant(ada), ["acme", undefined]),
    "auth.principal_cookie": renamed("principal_cookie", status(cookies), [200, 401]),
    "auth.role_cookie": renamed("role_cookie", status(cookies, "/api/approvals"), [200, 403]),
    "auth.tenant_cookie": renamed("tenant_cookie", tenant(cookies), ["acme", undefined]),
    "auth.header_mode_acknowledged": () => ({
      given: auth({ ...JWT_AUTH, mode: "header" }),
      set: auth({ header_mode_acknowledged: true }),
      ask: () => "started",
      answers: ["refused", "started"],
    }),
    "auth.trusted_proxy_ips": () => ({
      given: auth(behindProxy),
      set: auth({ trusted_proxy_ips: ["10.0.0.7"] }),
      ask: status(ada),
      answers: [200, 401],
    }),
    "auth.jwt_jwks_url": () => ({
      given: auth({ ...keyless, jwt_public_key_pem: "a key of nobody's" }),
      set: auth({ jwt_jwks_url: `${engine()}/jwks` }),
      ask: (server) => status(issued())(server),
      answers: [401, 200],
    }),
    "auth.cf_access_team_domain": () => ({
      // Without a key and without a team, there is nothing to verify a token with.
      given: auth(keyless),
      set: auth({ cf_access_team_domain: "team" }),
      ask: ({ config }) => (config.auth as Document).jwt_jwks_url,
      answers: ["refused", "https://team.cloudflareaccess.com/cdn-cgi/access/certs"],
      names: "auth.jwt_public_key_pem or",
    }),
    "auth.jwt_tenant_claim": () => ({
      given: auth({ ...JWT_AUTH, api_keys_enabled: true }),
      set: auth({ jwt_tenant_claim: "org" }),
      ask: (server) => tenant({ Authorization: `Bearer ${token({ roles: ["admin"], org: "acme" })}` })(server),
      answers: [undefined, "acme"],
    }),
    "auth.api_keys_enabled": () => ({
      given: auth(JWT_AUTH),
      set: auth({ api_keys_enabled: true }),
      ask: (server) => status({ Authorization: `Bearer ${token({ roles: ["admin"] })}` }, "/api/keys")(server),
      answers: [403, 200],
    }),
    "auth.identity_provider": () => ({
      given: auth(asksIdp("", { identity_provider: "local" })),
      set: auth({ identity_provider: "webhook" }),
      ask: status({}),
      answers: [401, 200],
    }),
    "auth.webhook_idp_url": () => ({
      given: auth(asksIdp("/down")),
      set: auth({ webhook_idp_url: `${engine()}/idp` }),
      ask: status({}),
      answers: [401, 200],
    }),
    "auth.webhook_idp_secret": () => ({
      given: auth(asksIdp("/signed", { webhook_idp_secret: JWT_SECRET, webhook_idp_require_signed_response: true })),
      set: auth({ webhook_idp_secret: `${JWT_SECRET}-2` }),
      ask: status({}),
      answers: [200, 401],
    }),
    "auth.webhook_idp_timeout_s": () => ({
      given: auth(asksIdp("/slow")),
      set: auth({ webhook_idp_timeout_s: 0.05 }),
      ask: status({}),
      answers: [200, 401],
    }),
    "auth.webhook_idp_require_signed_response": () => ({
      given: auth(asksIdp("", { webhook_idp_secret: JWT_SECRET, webhook_idp_require_signed_response: true })),
      set: auth({ webhook_idp_require_signed_response: false }),
      ask: status({}),
      answers: [401, 200],
    }),
    "auth.webhook_idp_require_response_nonce": () => ({
      given: auth(asksIdp("")),
      set: auth({ webhook_idp_require_response_nonce: true }),
      ask: status({}),
      answers: [200, 401],
    }),
    "auth.webhook_idp_forward_headers": () => ({
      given: auth(asksIdp("/badge")),
      set: auth({ webhook_idp_forward_headers: ["X-Badge"] }),
      ask: status(badge),
      answers: [401, 200],
    }),
    "auth.webhook_idp_forward_cookies": () => ({
      given: auth(asksIdp("/badge")),
      set: auth({ webhook_idp_forward_cookies: ["badge"] }),
      ask: status(badge),
      answers: [401, 200],
    }),
    "auth.delegate_roles": () => ({
      set: auth({ delegate_roles: false }),
      ask: ({ hub }) => hub.policyRole({ roles: new Set(["admin"]), claims: {} }),
      answers: ["admin", "viewer"],
    }),
  };
}
