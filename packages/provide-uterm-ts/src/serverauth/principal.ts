//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who a request is, in `jwt` mode.
 *
 * Port of `provide.uterm.server.auth.LocalIdentityProvider`'s JWT path: the
 * bearer header is read, the token is verified, and what the claims are
 * allowed to say becomes a principal.
 *
 * The single most important thing here is the fallback. A token that does not
 * verify does not raise out to the caller — it produces the *anonymous*
 * principal, exactly as a request with no token at all does, and the route
 * gate turns both into the same 401. Telling the two apart would answer, for
 * free, whether a guessed token was well-formed.
 */

import { PY_SPACE_CLASS, pyStr, pyStrip } from "../pycompat/index.ts";
import { canonicalTenantId } from "./api-keys.ts";
import { decodeJwt, type JwtClaims, JwtError } from "./jwt.ts";
import { HMAC_ALGORITHMS, isPublicKeyText } from "./public-key.ts";
import { filterKnownRoles, KNOWN_ROLES } from "./roles.ts";
import type { PublishedKey } from "./signature-key.ts";

const KNOWN_ROLE_SET = new Set(KNOWN_ROLES);

/**
 * Fill empty `jwt_jwks_url` / `jwt_issuer` from a Cloudflare Access team
 * domain, in place. Explicit operator values always win. `jwt_issuer`
 * defaults to the non-empty `"provide-uterm"`, so operators must clear it
 * for the team-domain issuer fill to apply — same as Go, C# and Python.
 *
 * Takes the raw parsed `auth` section rather than {@link AuthSettings}
 * because `jwt_jwks_url` is not read there: whoever fetches the key set picks
 * the key a token names and hands that in.
 */
export function applyCfAccessTeamDomain(auth: Record<string, unknown>): void {
  let team = String(auth.cf_access_team_domain ?? "").trim();
  if (team === "") {
    return;
  }
  team = team.replace(/^https?:\/\//, "");
  const slash = team.indexOf("/");
  if (slash >= 0) {
    team = team.slice(0, slash);
  }
  team = team.replace(/\.cloudflareaccess\.com$/, "").trim();
  if (team === "") {
    return;
  }
  if (String(auth.jwt_jwks_url ?? "").trim() === "") {
    auth.jwt_jwks_url = `https://${team}.cloudflareaccess.com/cdn-cgi/access/certs`;
  }
  if (String(auth.jwt_issuer ?? "").trim() === "") {
    auth.jwt_issuer = `https://${team}.cloudflareaccess.com`;
  }
}

/** The subset of `auth.*` configuration the JWT path reads. */
export interface AuthSettings {
  /** The HMAC secret or public key. */
  jwt_public_key_pem: string | null;
  jwt_algorithms: readonly string[];
  jwt_issuer: string;
  jwt_audience: string;
  jwt_roles_claim: string;
  jwt_scopes_claim: string;
  jwt_tenant_claim: string;
  clock_skew_seconds: number;
  /**
   * Applied when a verified JWT carries no known roles (typical Cloudflare
   * Access JWTs have no roles claim). Go, C# and Python already have this
   * field; ported here for parity.
   */
  jwt_default_role?: string | null | undefined;
}

/** Who the server decided a request is. */
export interface ServerPrincipal {
  subject_id: string;
  tenant_id: string | null;
  roles: ReadonlySet<string>;
  scopes: ReadonlySet<string>;
  claims: JwtClaims;
  /** The one session this principal's admin role covers, or null for all of them. */
  admin_session_scope: string | null;
  /** Whether this is who a tunnel's share link stands for. */
  tunnel_share?: boolean | undefined;
  /** Who the tunnel link stands for that the caller holds besides, which is good for the terminal only. */
  link?: ServerPrincipal | undefined;
}

/**
 * The claims a token must carry, whatever else it says.
 *
 * `sub` because a request with no subject cannot be audited, and `exp`
 * because a token with no expiry is one that never stops working.
 */
export const REQUIRED_JWT_CLAIMS: readonly string[] = ["sub", "exp"];

/** The subject a request that authenticated nobody is filed under. */
export const ANONYMOUS_SUBJECT = "anonymous";

/** What the reference splits a textual scopes claim on, and with commas a textual roles claim. */
const SPACES = new RegExp(`${PY_SPACE_CLASS}+`);
const ROLE_SEPARATORS = new RegExp(`(?:,|${PY_SPACE_CLASS})+`);

/**
 * The bearer token an `Authorization` header carries, if it carries one.
 *
 * Split on the *first* space only, then trimmed — so `Bearer  abc` is `abc`
 * and `Bearer abc def` is `abc def`, both as the reference reads them. A
 * header that is not two parts, or whose scheme is not bearer, is no token
 * rather than an error: the caller is anonymous either way.
 */
export function extractBearerToken(headers: { get(name: string): string | null }): string | undefined {
  const authorization = (headers.get("authorization") ?? "").trim();
  if (authorization === "") {
    return undefined;
  }
  const boundary = authorization.indexOf(" ");
  if (boundary === -1) {
    return undefined;
  }
  if (authorization.slice(0, boundary).toLowerCase() !== "bearer") {
    return undefined;
  }
  // The reference falls back to "no token" for an empty remainder. That
  // cannot happen once the whole header has been trimmed: a scheme followed
  // by nothing but whitespace has already lost it, and was refused above as a
  // header of one part.
  return authorization.slice(boundary + 1).trim();
}

/** The principal a request that proved nothing gets. */
export function anonymousPrincipal(): ServerPrincipal {
  return {
    subject_id: ANONYMOUS_SUBJECT,
    tenant_id: null,
    roles: new Set(["viewer"]),
    scopes: new Set(),
    claims: {},
    admin_session_scope: null,
  };
}

/**
 * The roles a claim set is allowed to hold, after the allow-list.
 *
 * A claim that is neither a text nor a list says nothing about roles. That is no
 * error, and one without a role this server knows is no different, as every token
 * of Cloudflare Access is: `jwt_default_role` stands in, or else the role that
 * may do least.
 */
export function rolesFromClaims(claims: JwtClaims, settings: AuthSettings): ReadonlySet<string> {
  const raw = claims[settings.jwt_roles_claim];
  const pieces = typeof raw === "string" ? raw.split(ROLE_SEPARATORS) : Array.isArray(raw) ? raw : [];
  const known = pieces.map((piece) => pyStrip(pyStr(piece)).toLowerCase()).filter((role) => KNOWN_ROLE_SET.has(role));
  return known.length > 0 ? new Set(known) : filterKnownRoles([settings.jwt_default_role ?? ""]);
}

/** The scopes a claim set holds. Unlike roles, these are not filtered. */
export function scopesFromClaims(claims: JwtClaims, settings: AuthSettings): ReadonlySet<string> {
  const raw = claims[settings.jwt_scopes_claim];
  const pieces = typeof raw === "string" ? raw.split(SPACES) : Array.isArray(raw) ? raw : [];
  return new Set(pieces.map((piece) => pyStrip(pyStr(piece))).filter((scope) => scope !== ""));
}

/** The claim an issuer confines an admin to one session with. */
const ADMIN_SESSION_SCOPE_CLAIM = "admin_session_scope";
const ADMIN_SESSION_SCOPE = /^[A-Za-z0-9_-]{1,128}$/;

/**
 * The one session a token's admin role is confined to, or null for a token
 * that does not ask to be confined.
 *
 * A claim that cannot be read refuses the token. Its issuer meant to confine
 * it, so "unscoped" would be the widest reading of the narrowest request.
 *
 * @throws {JwtError} When the claim is there, null included, and names no session.
 */
function adminSessionScope(claims: JwtClaims): string | null {
  if (!Object.hasOwn(claims, ADMIN_SESSION_SCOPE_CLAIM)) {
    return null;
  }
  const raw = claims[ADMIN_SESSION_SCOPE_CLAIM];
  const scope = typeof raw === "string" ? pyStrip(raw) : "";
  if (!ADMIN_SESSION_SCOPE.test(scope)) {
    throw new JwtError("ValueError", `invalid ${ADMIN_SESSION_SCOPE_CLAIM} claim`);
  }
  return scope;
}

/**
 * Verify a token and turn it into a principal.
 *
 * @param key What to verify it with: the configured key, unless it is one out of a key set.
 * @throws {JwtError} When the token does not verify, when it carries no
 *   usable subject, or when this deployment configured no key to check it
 *   with — the last being a refusal rather than an unverified accept.
 */
export function principalFromJwtToken(
  token: string,
  settings: AuthSettings,
  now?: (() => number) | undefined,
  key: string | PublishedKey | null = settings.jwt_public_key_pem,
): ServerPrincipal {
  if (key === null || (typeof key === "string" && pyStrip(key) === "")) {
    throw new JwtError("ValueError", "jwt_public_key_pem or jwt_jwks_url must be configured in jwt mode");
  }
  const claims = decodeJwt(token, {
    key,
    // A public key's text signs nothing: whoever has read it could sign with it.
    algorithms:
      typeof key === "string" && isPublicKeyText(key)
        ? settings.jwt_algorithms.filter((name) => !HMAC_ALGORITHMS.has(name))
        : settings.jwt_algorithms,
    // Neither can be absent: the reference types both as plain strings, so a
    // deployment cannot switch either check off by leaving one unset.
    issuer: settings.jwt_issuer,
    audience: settings.jwt_audience,
    // The reference floors a negative skew at zero rather than letting it
    // shorten a token's life.
    leeway: Math.max(0, Math.trunc(settings.clock_skew_seconds)),
    require: REQUIRED_JWT_CLAIMS,
    now,
  });

  // Present, and a text: both were checked.
  const subject = pyStrip(claims.sub as string);
  if (subject === "") {
    throw new JwtError("ValueError", "sub claim is required");
  }
  const claimed = claims[settings.jwt_tenant_claim];
  const rawTenant = claimed === undefined || claimed === null ? "" : pyStrip(pyStr(claimed));
  const tenant = canonicalTenantId(rawTenant);
  if (rawTenant !== "" && tenant === undefined) {
    throw new JwtError("ValueError", "invalid tenant_id claim");
  }
  return {
    subject_id: subject,
    tenant_id: tenant ?? null,
    roles: rolesFromClaims(claims, settings),
    scopes: scopesFromClaims(claims, settings),
    claims,
    admin_session_scope: adminSessionScope(claims),
  };
}

/**
 * The principal for a request, or the anonymous one.
 *
 * Every way of failing lands on the same principal, which is what makes "no
 * credential" and "a credential that does not verify" indistinguishable to
 * whoever sent them.
 */
export function resolveJwtPrincipal(
  headers: { get(name: string): string | null },
  settings: AuthSettings,
  now?: (() => number) | undefined,
): ServerPrincipal {
  const token = extractBearerToken(headers);
  if (token === undefined) {
    return anonymousPrincipal();
  }
  try {
    return principalFromJwtToken(token, settings, now);
  } catch {
    return anonymousPrincipal();
  }
}
