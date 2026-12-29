//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who a caller is, by what this server itself can check. */

import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { clearEgressCache } from "../egress/index.ts";
import { ApiKeyStore, encodeJwt } from "../serverauth/index.ts";
import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { loadGolden, loadSpec } from "../testing/golden.ts";
import { Issuer } from "../testing/issuer.ts";
import { JWT_AUTH, JWT_SECRET } from "../testing/jwt-auth.ts";
import { OutboundWire } from "../testing/outbound-wire.ts";
import { recording } from "../testing/recording-logger.ts";
import { ADMIN, ask, NOW, serve } from "../testing/served.ts";
import { AuditLog } from "./audit-log.ts";
import { type Caller, LocalIdentity, type LocalIdentitySettings } from "./identity.ts";

const { auth_modes: modes, header_mode: headerRows } = loadGolden<{
  auth_modes: { mode: string; headers: Record<string, string>; status: number }[];
  header_mode: {
    name: string;
    headers: Record<string, string>;
    cookies: Record<string, string>;
    subject: string;
    roles: string[];
    tenant: string | null;
  }[];
}>("security_identity_golden.json");

const wire = new OutboundWire(["idp.example", "team.cloudflareaccess.com"]);
beforeAll(() => wire.listen());
afterAll(() => wire.close());
beforeEach(() => {
  wire.reset();
  clearEgressCache();
});

/** What tells callers apart by `auth`, and what it wrote down. */
function identity(auth: Partial<LocalIdentitySettings>) {
  const log = recording();
  const apiKeys = new ApiKeyStore({ now: () => NOW });
  const local = new LocalIdentity({
    auth: { ...(SERVER_CONFIG_DEFAULTS.auth as LocalIdentitySettings), ...JWT_AUTH, ...auth },
    apiKeys,
    audit: new AuditLog(log.logger),
    logger: log.logger,
    now: () => NOW,
    outbound: { resolve: async () => ["10.0.0.1"], dial: wire.dialler(true), ca: wire.ca },
  });
  const from = (headers: Record<string, string>, clientAddress?: string) =>
    local.principal({ headers: new Headers(headers), clientAddress } satisfies Caller);
  const audited = () =>
    log.events("audit_event").map(({ action, principal, detail }) => ({ action, principal, detail }));
  return { from, apiKeys, log, audited };
}

const claims = (sub: string) => ({ sub, iss: "provide-uterm", aud: "provide-uterm-server", exp: NOW + 60 });
const token = (sub: string) => encodeJwt({ ...claims(sub), roles: ["operator"] }, JWT_SECRET);

describe("a mode in which only an API key says who somebody is", () => {
  it("replays every row", () => expect(modes).toHaveLength(10));

  it.each(modes)("$mode with $headers", async ({ mode, headers, status }) => {
    const { from, apiKeys } = identity({ mode, api_keys_enabled: true });
    const [key] = apiKeys.createForTenant("acme", "mine", { scopes: ["viewer"] });
    const sent = Object.entries(headers).map(([name, value]) => [name, value.replace("{key}", key)]);
    expect((await from(Object.fromEntries(sent))).subject_id !== "anonymous").toBe(status === 200);
  });

  it("is a mode a server serves", async () => {
    for (const mode of ["api_key", "webhook"]) {
      const server = serve([], { auth: { ...JWT_AUTH, mode, api_keys_enabled: true } });
      // The admin of `jwt` mode, whom nobody knows here.
      expect((await ask(server, "GET", "/api/sessions", undefined, ADMIN)).status).toBe(401);
    }
  });
});

describe("an API key", () => {
  const KEYS = { api_keys_enabled: true };

  it("is its tenant's, with the strongest role it names and everything that role may do", async () => {
    const { from, apiKeys, audited } = identity(KEYS);
    const [key, { keyId }] = apiKeys.createForTenant("acme", "mine", { scopes: ["viewer", "operator"] });
    // Before the token: it is what the caller chose to show besides.
    expect(await from({ "X-Api-Key": ` ${key} `, Authorization: `Bearer ${token("olga")}` })).toEqual({
      subject_id: `apikey:${keyId}`,
      tenant_id: "acme",
      roles: new Set(["operator"]),
      scopes: new Set(["*"]),
      claims: { key_id: keyId, key_name: "mine" },
      admin_session_scope: null,
    });
    expect(audited()).toEqual([{ action: "auth.success", principal: keyId, detail: { method: "api_key" } }]);
  });

  it("that is refused leaves the caller whatever else it brings", async () => {
    const { from, apiKeys, audited, log } = identity(KEYS);
    const [tenantless, one] = apiKeys.create("old", { scopes: ["admin"] });
    const [mistyped, two] = apiKeys.createForTenant("acme", "typo", { scopes: ["administrator", "Admin"] });
    for (const key of ["nobody-knows-it", tenantless, mistyped]) {
      expect((await from({ "X-Api-Key": key })).subject_id).toBe("anonymous");
    }
    expect((await from({ "X-Api-Key": tenantless, Authorization: `Bearer ${token("olga")}` })).subject_id).toBe("olga");
    const missing = { method: "api_key", key_id: one.keyId, reason: "missing_or_invalid_tenant" };
    const unrecognized = { method: "api_key", key_id: two.keyId, reason: "unrecognized_or_empty_scope" };
    expect(audited()).toEqual([
      { action: "auth.failure", principal: "", detail: { method: "api_key" } },
      { action: "auth.failure", principal: "", detail: missing },
      { action: "auth.failure", principal: "", detail: unrecognized },
      { action: "auth.failure", principal: "", detail: missing },
      { action: "auth.success", principal: "olga", detail: {} },
    ]);
    expect(log.events("api_key_auth_failed")).toEqual([
      { key_id: "unknown" },
      { key_id: one.keyId, reason: "missing_or_invalid_tenant" },
      { key_id: two.keyId, reason: "unrecognized_or_empty_scope" },
      { key_id: one.keyId, reason: "missing_or_invalid_tenant" },
    ]);
  });

  it("is not looked at unless there are to be any", async () => {
    const { from, apiKeys, audited } = identity({});
    const [key] = apiKeys.createForTenant("acme", "mine", { scopes: ["viewer"] });
    expect((await from({ "X-Api-Key": key })).subject_id).toBe("anonymous");
    expect(audited()).toEqual([]);
    const blank = identity(KEYS);
    for (const headers of [{ "X-Api-Key": " " }, {}] as Record<string, string>[]) {
      expect((await blank.from(headers)).subject_id).toBe("anonymous");
    }
    expect(blank.audited()).toEqual([]);
  });
});

describe("a caller a proxy vouches for", () => {
  it.each(headerRows)("$name", async ({ headers, cookies, subject, roles, tenant }) => {
    const { from } = identity({ mode: "header" });
    const cookie = Object.entries(cookies).map((pair) => pair.join("="));
    const principal = await from({ ...headers, Cookie: cookie.join("; ") });
    expect([principal.subject_id, [...principal.roles], principal.tenant_id]).toEqual([subject, roles, tenant]);
  });

  it("is believed from the proxies there are, and nobody else", async () => {
    const { from, audited, log } = identity({ mode: "header", trusted_proxy_ips: ["10.0.0.7", " ::1 ", "proxy"] });
    const alice = { "X-Uterm-Principal": "alice", "X-Uterm-Role": "admin", "X-Forwarded-For": "10.0.0.7" };
    for (const address of ["10.0.0.7", "::ffff:10.0.0.7", "0:0:0:0:0:0:0:1"]) {
      expect((await from(alice, address)).subject_id).toBe("alice");
    }
    expect(audited()).toEqual([]);
    for (const address of ["10.0.0.8", undefined]) {
      expect((await from(alice, address)).subject_id).toBe("anonymous");
    }
    const refused = (source: string) => ({
      action: "auth.failure",
      principal: "",
      detail: { method: "header", reason: "untrusted_source", source_ip: source },
    });
    expect(audited()).toEqual([refused("10.0.0.8"), refused("")]);
    expect(log.events("header_auth_rejected_untrusted_source")).toEqual([
      { trusted_proxy_count: 3 },
      { trusted_proxy_count: 3 },
    ]);
  });

  it("is told to a server that asks for its address", async () => {
    const { proxy } = loadSpec<{ proxy: string }>("hosted_diagnostics.json");
    const auth = { ...JWT_AUTH, mode: "header", header_mode_acknowledged: true, trusted_proxy_ips: [proxy] };
    const { logger, events } = recording();
    const { app } = serve([], { auth }, { logger });
    expect(events("auth_mode_header_trusts_identity_headers")).toEqual([
      { trusted_proxy_count: 1, reason: "a caller that reaches this server directly can claim any identity" },
    ]);
    const request = () =>
      new Request("http://127.0.0.1/api/sessions", {
        headers: { "X-Uterm-Principal": "alice", "X-Uterm-Role": "admin" },
      });
    expect((await app.handle(request(), proxy)).status).toBe(200);
    expect((await app.handle(request(), "10.0.0.8")).status).toBe(401);
  });
});

describe("a caller with a token", () => {
  it("is known by the first there is, and by no other", async () => {
    const { from, audited } = identity({ token_cookie: "mine" });
    const everywhere = {
      Authorization: `Bearer ${token("bearer")}`,
      "Cf-Access-Jwt-Assertion": token("access"),
      Cookie: `mine=${token("cookie")}; CF_Authorization=${token("browser")}`,
    };
    const { Authorization: _one, ...access } = everywhere;
    const { "Cf-Access-Jwt-Assertion": _two, ...cookies } = access;
    expect((await from(everywhere)).subject_id).toBe("bearer");
    expect((await from({ ...access, Authorization: "Bearer " })).subject_id).toBe("access");
    expect((await from({ ...cookies, "Cf-Access-Jwt-Assertion": " " })).subject_id).toBe("browser");
    expect((await from({ Cookie: `mine=" ${token("cookie")} "` })).subject_id).toBe("cookie");
    expect((await from({ ...everywhere, Authorization: "Bearer x" })).subject_id).toBe("anonymous");
    // The name Access sends in plain text proves nothing.
    expect((await from({ "Cf-Access-Authenticated-User-Email": "a@b.example" })).subject_id).toBe("anonymous");
    expect(audited().map(({ action, principal, detail }) => [action, principal, detail])).toEqual([
      ["auth.success", "bearer", {}],
      ["auth.success", "access", {}],
      ["auth.success", "browser", {}],
      ["auth.success", "cookie", {}],
      ["auth.failure", "", {}],
    ]);
  });
});

describe("a caller whose issuer publishes its keys", () => {
  const issuer = new Issuer();
  const publishing = () => {
    wire.answer = () => ({ body: issuer.keySet() });
  };
  const signed = (claimed: Record<string, unknown>, kid?: string) => ({
    Authorization: `Bearer ${issuer.token(claimed, kid)}`,
  });
  const PUBLISHED = { jwt_jwks_url: "https://idp.example/jwks", jwt_algorithms: ["ES256"] };

  it("is known by the key its token names, and the configured key is not used", async () => {
    publishing();
    const { from, audited, log } = identity(PUBLISHED);
    expect((await from(signed(claims("ada")))).subject_id).toBe("ada");
    expect((await from(signed(claims("ada"), "k2"))).subject_id).toBe("anonymous");
    expect((await from(signed(claims("ada"), ""))).subject_id).toBe("anonymous");
    expect((await from({ Authorization: `Bearer ${token("olga")}` })).subject_id).toBe("anonymous");
    expect(wire.arrived).toHaveLength(1);
    const [, ...failures] = audited().map(({ detail }) => detail);
    expect(failures).toEqual([{}, {}, {}]);
    expect(JSON.stringify(log.lines)).not.toContain("k2");
    expect(log.events("jwt_auth_failed")).toEqual(Array(3).fill({ error: "Error" }));
  });

  it("may be Cloudflare Access's, by its team domain alone", async () => {
    publishing();
    const auth = {
      mode: "jwt",
      worker_bearer_token: JWT_AUTH.worker_bearer_token,
      cf_access_team_domain: "team",
      jwt_issuer: "",
      jwt_algorithms: ["ES256"],
      jwt_default_role: "admin",
    };
    const outbound = { resolve: async () => ["10.0.0.1"], dial: wire.dialler(true), ca: wire.ca };
    const server = serve([], { auth }, { outbound });
    const issued = { ...claims("ada"), iss: "https://team.cloudflareaccess.com" };
    const assertion = { "Cf-Access-Jwt-Assertion": issuer.token(issued) };
    expect((await ask(server, "GET", "/api/sessions", undefined, assertion)).status).toBe(200);
    expect(wire.arrived.map(({ headers, target }) => `${headers.host}${target}`)).toEqual([
      "team.cloudflareaccess.com/cdn-cgi/access/certs",
    ]);
  });
});
