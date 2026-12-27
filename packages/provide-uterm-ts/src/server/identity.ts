//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who a caller is, by an API key, a token, or the word of a trusted proxy.
 *
 * Port of `LocalIdentityProvider` of the Python module
 * `provide.uterm.server.auth`. Somebody whose credentials are refused is nobody,
 * just as somebody without any: why is for the log and the audit chain.
 */

import { canonicalTenantId } from "../auth/tenancy.ts";
import type { OutboundWay } from "../egress/index.ts";
import { ipAddress, ipToString, ipv4Mapped, pyStrip } from "../pycompat/index.ts";
import {
  type ApiKeyStore,
  type AuthSettings,
  anonymousPrincipal,
  extractBearerToken,
  type HeaderAuthSettings,
  KNOWN_ROLES,
  principalFromHeaders,
  principalFromJwtToken,
  type ServerPrincipal,
  unverifiedKeyId,
} from "../serverauth/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { Logger } from "../telemetry/index.ts";
import type { AuditLog } from "./audit-log.ts";
import { cookiesOf } from "./cookies.ts";
import { KeySet } from "./key-set.ts";

/** What a request says of who sent it. */
export interface Caller {
  headers: { get(name: string): string | null };
  /** The other end of the connection, and never an address that a header names. */
  clientAddress?: string | undefined;
}

/** Tells callers apart. */
export interface IdentityProvider {
  /** Who `caller` is, or the anonymous principal. Never fails: what cannot be checked is refused. */
  principal(caller: Caller): Promise<ServerPrincipal>;
}

/** The settings callers are known by. */
export interface LocalIdentitySettings extends AuthSettings, HeaderAuthSettings {
  /** `jwt`, `header`, or a mode in which only an API key says who somebody is. */
  mode: string;
  jwt_jwks_url: string | null;
  token_cookie: string;
  api_keys_enabled: boolean;
  trusted_proxy_ips: readonly string[];
}

/** What it takes to tell callers apart. */
export interface LocalIdentityOptions {
  auth: LocalIdentitySettings;
  apiKeys: ApiKeyStore;
  audit: AuditLog;
  logger: Logger;
  /** Wall clock in seconds. */
  now: () => number;
  /** How the issuer's keys are fetched. */
  outbound: OutboundWay;
}

/**
 * Where Cloudflare Access puts its token. It is checked like any other; the
 * names it also sends in plain text are not looked at.
 */
const CF_ACCESS_HEADER = "cf-access-jwt-assertion";
const CF_ACCESS_COOKIE = "CF_Authorization";

/** What the holder of an API key goes by, followed by the key's id. */
export const API_KEY_SUBJECT = "apikey:"; // pragma: allowlist secret

/** An address as it is compared: a dual-stack listener reports an IPv4 peer as mapped. */
function comparable(text: string): string {
  const address = ipAddress(pyStrip(text));
  return address === undefined ? text : ipToString(ipv4Mapped(address) ?? address);
}

export class LocalIdentity implements IdentityProvider {
  readonly #options: LocalIdentityOptions;
  readonly #keySet: KeySet | undefined;
  readonly #trusted: ReadonlySet<string>;

  constructor(options: LocalIdentityOptions) {
    const { auth, outbound } = options;
    this.#options = options;
    this.#keySet = auth.jwt_jwks_url ? new KeySet({ ...outbound, url: auth.jwt_jwks_url }) : undefined;
    this.#trusted = new Set(auth.trusted_proxy_ips.map(comparable));
  }

  async principal(caller: Caller): Promise<ServerPrincipal> {
    const { mode } = this.#options.auth;
    return (
      this.#byApiKey(caller) ??
      (mode === "header"
        ? this.#byHeaders(caller)
        : mode === "jwt"
          ? await this.#byToken(caller)
          : anonymousPrincipal())
    );
  }

  #byHeaders({ headers, clientAddress = "" }: Caller): ServerPrincipal {
    const { auth, audit, logger } = this.#options;
    // Startup refuses a server that others can reach and that trusts no proxy.
    if (this.#trusted.size > 0 && !this.#trusted.has(comparable(clientAddress))) {
      logger.warn({ source: clientAddress, trusted: [...this.#trusted] }, "header_auth_rejected_untrusted_source");
      const detail = { method: "header", reason: "untrusted_source", source_ip: clientAddress };
      audit.record({ action: "auth.failure", detail });
      return anonymousPrincipal();
    }
    return principalFromHeaders(headers, Object.fromEntries(cookiesOf(headers)), auth);
  }

  async #byToken({ headers }: Caller): Promise<ServerPrincipal> {
    const { auth, audit, logger, now } = this.#options;
    const cookies = cookiesOf(headers);
    const token = [
      extractBearerToken(headers),
      headers.get(CF_ACCESS_HEADER),
      cookies.get(CF_ACCESS_COOKIE),
      cookies.get(auth.token_cookie),
    ]
      .map((found) => pyStrip(found ?? ""))
      .find((found) => found !== "");
    if (token === undefined) {
      return anonymousPrincipal();
    }
    try {
      const key = await this.#keySet?.key(unverifiedKeyId(token));
      const principal = principalFromJwtToken(token, auth, now, key);
      audit.record({ action: "auth.success", principal: principal.subject_id, tenantId: principal.tenant_id });
      return principal;
    } catch (error) {
      const said = (error as Error).message;
      logger.warn({ error: diagnosticCode(error) }, "jwt_auth_failed");
      audit.record({ action: "auth.failure", detail: { error: said } });
      return anonymousPrincipal();
    }
  }

  /** Whose API key it is, or nothing where the caller may still say so in another way. */
  #byApiKey({ headers }: Caller): ServerPrincipal | undefined {
    const { auth, apiKeys, audit, logger } = this.#options;
    const raw = auth.api_keys_enabled ? pyStrip(headers.get("x-api-key") ?? "") : "";
    if (raw === "") {
      return undefined;
    }
    const key = apiKeys.validate(raw);
    if (key === undefined) {
      logger.warn({ key_id: "unknown" }, "api_key_auth_failed");
      audit.record({ action: "auth.failure", detail: { method: "api_key" } });
      return undefined;
    }
    const { keyId, name, scopes, tenantId } = key;
    const tenant = canonicalTenantId(tenantId);
    // The strongest that is named, and exactly: a typo is no admin.
    const role = KNOWN_ROLES.findLast((one) => scopes.has(one));
    if (tenant === undefined || role === undefined) {
      const reason = tenant === undefined ? "missing_or_invalid_tenant" : "unrecognized_or_empty_scope";
      logger.warn({ key_id: keyId, reason }, "api_key_auth_failed");
      audit.record({ action: "auth.failure", detail: { method: "api_key", key_id: keyId, reason } });
      return undefined;
    }
    audit.record({ action: "auth.success", principal: keyId, tenantId: tenant, detail: { method: "api_key" } });
    return {
      ...anonymousPrincipal(),
      subject_id: `${API_KEY_SUBJECT}${keyId}`,
      tenant_id: tenant,
      roles: new Set([role]),
      scopes: new Set(["*"]),
      claims: { key_id: keyId, key_name: name },
    };
  }
}
