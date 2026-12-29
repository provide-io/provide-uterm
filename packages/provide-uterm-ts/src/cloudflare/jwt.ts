//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Claim handling for the Worker's JWT authentication.
 *
 * Port of the pure half of the Python module
 * `provide.uterm.cloudflare.auth.jwt` — everything either side of the
 * signature check: splitting the token, choosing a key from a JWKS,
 * validating the standard claims, and deriving roles from what is left.
 *
 * The Worker is always internet-facing and has no dev bypass, so every
 * principal comes from a cryptographically verified token. Nothing here
 * decides that a token is *authentic*; it decides what an authentic token is
 * allowed to say.
 */

import {
  canonicalTenantId,
  identityOf,
  isOfOneTenant,
  isOwnerIn,
  type OfATenant,
  type TenantMember,
} from "../auth/tenancy.ts";
import { parseJson } from "../control-channel/index.ts";
import { pyB64UrlDecode } from "../pycompat/base64.ts";
import { pyStr, pyStrip } from "../pycompat/str.ts";
import { isAscii, type JwtConfig } from "./config.ts";
import { readCookie } from "./http.ts";

/** A token that cannot be trusted, whatever the reason. */
export class JwtValidationError extends Error {}

/** Who a verified token says it is. */
export interface Principal {
  subjectId: string;
  /** What they are everywhere. An admin of one session only is none here. */
  roles: readonly string[];
  /** The one session that they are an admin of, if their issuer confined them to it. */
  adminOf?: string | undefined;
  /** The tenant that they are of, if any. */
  tenantId?: string | undefined;
  /** Who says so. Two of them may each have somebody of one name. */
  issuer?: string | undefined;
  /** When their sign-in is over, in seconds since the epoch. Nothing if that is too far off to count. */
  signedInUntil?: number | undefined;
}

/** Whether somebody is an admin of the whole deployment. One with a tenant is an admin of that. */
export const isAdmin = ({ roles, tenantId }: Principal): boolean => tenantId === undefined && roles.includes("admin");

/** Somebody, as the rule goes by them that every implementation has in common. */
const memberOf = ({ subjectId, tenantId }: Principal): TenantMember => ({ subject_id: subjectId, tenant_id: tenantId });

/** Whether somebody has the role of an admin, or has it for this session. */
const hasAdminRole = ({ roles, adminOf }: Principal, { session_id }: OfATenant): boolean =>
  roles.includes("admin") || (session_id !== undefined && adminOf === session_id);

/**
 * Whether a session or a profile is within reach of somebody, who reaches
 * nothing of another tenant.
 *
 * Asked ahead of every other rule, so that none can let anybody else in. Unlike
 * the servers the Worker takes nobody for a link's holder by their name.
 */
export const reaches = (principal: Principal, thing: OfATenant): boolean =>
  isOfOneTenant(memberOf(principal), thing) || (principal.tenantId === undefined && hasAdminRole(principal, thing));

/** Whether somebody is an admin of a session or a profile: of all there are, of its tenant, or of it alone. */
export const isAdminOf = (principal: Principal, thing: OfATenant): boolean =>
  reaches(principal, thing) && hasAdminRole(principal, thing);

/** Whether a session or a profile is somebody's own. */
export const isOwnerOf = (principal: Principal, thing: OfATenant & { owner?: unknown }): boolean =>
  isOwnerIn(memberOf(principal), { ...thing, owner: thing.owner as string | null });

/** Who somebody is among the people of every tenant. */
export const nameOf = (principal: Principal): string => identityOf(memberOf(principal));

/**
 * Whether to answer somebody about a session, and not as for an id that there is not.
 *
 * One that nobody described is as good as none, except to an admin of it.
 */
export const isThereFor = (principal: Principal, session: OfATenant & { visibility?: unknown }): boolean =>
  session.visibility === "public" ||
  ((Boolean(session.visibility) || hasAdminRole(principal, session)) && reaches(principal, session));

/** Whether somebody may make sessions, and what they are made from. An admin of one session may, and a viewer only watches. */
export const mayMake = (principal: Principal): boolean =>
  principal.adminOf !== undefined || resolveRole(principal) !== FALLBACK_ROLE;

/** Whether a session is somebody's own to say what becomes of. An owner who is a viewer now only watches. */
export const runsOwn = (principal: Principal, session: OfATenant & { owner?: unknown }): boolean =>
  mayMake(principal) && isOwnerOf(principal, session);

/**
 * The tenant that a token says somebody is of, or nothing if it is of none.
 *
 * @throws {JwtValidationError} For one that is said and is no tenant's name:
 *   without it they would be somebody else.
 */
export function tenantOf(claims: unknown, { jwt_tenant_claim: name }: JwtConfig): string | undefined {
  const said = pyStrip(pyStr(claimAt(claims, name) ?? ""));
  const tenant = canonicalTenantId(said);
  if (said !== "" && tenant === undefined) {
    throw new JwtValidationError(`invalid ${name} claim`);
  }
  return tenant;
}

const ADMIN_SESSION_SCOPE = /^[A-Za-z0-9_-]{1,128}$/;

/**
 * The only session that a token's admin role is for, or nothing if it is for all.
 *
 * @throws {JwtValidationError} For a claim that is there, null included, and
 *   names no session: it was meant to confine too.
 */
export function adminSessionScope(
  claims: unknown,
  { jwt_admin_session_scope_claim: name }: JwtConfig,
): string | undefined {
  const raw = claimAt(claims, name);
  if (raw === undefined) {
    return undefined;
  }
  const scope = typeof raw === "string" ? pyStrip(raw) : undefined;
  if (scope === undefined || !ADMIN_SESSION_SCOPE.test(scope)) {
    throw new JwtValidationError(`invalid ${name} claim`);
  }
  return scope;
}

/** A token split into the parts a verifier needs. */
export interface JwtParts {
  header: unknown;
  payload: unknown;
  signature: Uint8Array;
  /** The bytes the signature covers, exactly as they arrived. */
  signingInput: Uint8Array;
}

/** The roles this system knows, strongest first. */
const KNOWN_ROLES = ["admin", "operator", "viewer"] as const;

/** The role a principal falls back to when it holds none this system knows. */
const FALLBACK_ROLE = "viewer";

/** The cookie a browser WebSocket carries its token in. */
const ACCESS_COOKIE = "CF_Authorization";

/** The authorization scheme, compared case-insensitively. */
const BEARER_PREFIX = "bearer ";

/**
 * Decode one base64url segment, the way CPython does.
 *
 * The semantics — padding computed before anything outside the alphabet is
 * discarded — live in `pycompat/base64`, because the server's own JWT path
 * needs the same decoder and two copies of a decoder are two decoders.
 */
export function b64urlDecode(text: string): Uint8Array {
  return pyB64UrlDecode(text);
}

/** Split a token into its header, payload, signature and signed bytes. */
export function parseJwtParts(token: string): JwtParts {
  const parts = token.split(".");
  if (parts.length !== 3) {
    throw new JwtValidationError("malformed JWT: expected 3 parts");
  }
  const [header, payload, signature] = parts as [string, string, string];
  return {
    // Not checked for being an object: nothing downstream does either, and a
    // header that is a list simply reads its fields as absent and fails the
    // algorithm check.
    header: parseJson(Buffer.from(b64urlDecode(header)).toString("utf8")),
    payload: parseJson(Buffer.from(b64urlDecode(payload)).toString("utf8")),
    signature: b64urlDecode(signature),
    // The bytes as they arrived. Re-encoding the header from the parsed
    // object would change them, and every signature would fail.
    signingInput: new TextEncoder().encode(`${header}.${payload}`),
  };
}

/** Read a field off a claims object, whatever shape it arrived in. */
function claim(source: unknown, name: string): unknown {
  return typeof source === "object" && source !== null ? (source as Record<string, unknown>)[name] : undefined;
}

/**
 * The claim of a name, which may be the path to one below others, as `custom.roles`.
 *
 * Cloudflare Access puts what an identity provider says below `custom`. A name
 * may have dots of its own, as that of `https://example.com/roles`: a claim
 * whose name is all that is left of the path comes first.
 */
function claimAt(claims: unknown, name: string): unknown {
  if (typeof claims !== "object" || claims === null || Array.isArray(claims)) {
    return undefined;
  }
  const own = new Map(Object.entries(claims));
  const dot = name.indexOf(".");
  if (own.has(name) || dot === -1) {
    return own.get(name);
  }
  return claimAt(own.get(name.slice(0, dot)), name.slice(dot + 1));
}

/**
 * Choose a key from a JWKS by the token's key id, or failing that its
 * algorithm.
 *
 * A named key id wins outright: a key whose algorithm merely matches is not a
 * substitute for the one the token asked for, and verifying against it would
 * accept a token signed by a key the issuer had rotated away from.
 */
export function findJwk(jwks: unknown, kid?: string, alg?: string): Record<string, unknown> {
  const keys = claim(jwks, "keys");
  if (!Array.isArray(keys) || keys.length === 0) {
    // Distinct from "no matching key": one is a misconfigured endpoint, the
    // other a rotated key.
    throw new JwtValidationError("JWKS contains no keys");
  }
  for (const key of keys) {
    if (kid !== undefined) {
      if (claim(key, "kid") === kid) {
        return { ...(key as Record<string, unknown>) };
      }
      continue;
    }
    const keyAlg = claim(key, "alg");
    if (alg === undefined || keyAlg === undefined || keyAlg === alg) {
      return { ...(key as Record<string, unknown>) };
    }
  }
  throw new JwtValidationError("no matching key found in JWKS");
}

/** Refuse a token with no expiry, or one past it. */
export function checkExp(payload: unknown, now: number, leeway: number): void {
  const exp = claim(payload, "exp");
  // Absent rather than skipped: a token with no expiry is not a token that
  // never expires.
  if (exp === undefined || exp === null) {
    throw new JwtValidationError("missing exp claim");
  }
  if (typeof exp !== "number") {
    throw new JwtValidationError("invalid exp claim");
  }
  if (now > exp + leeway) {
    throw new JwtValidationError("token has expired");
  }
}

/**
 * How much the clocks may differ, in seconds.
 *
 * Never negative: the setting means tolerance, and read literally a
 * negative one would expire a token *early*, which is the opposite.
 */
const leewayOf = (config: JwtConfig): number => Math.max(0, Math.trunc(config.clock_skew_seconds));

/**
 * When a sign-in is over that a token stands for, in seconds since the epoch.
 *
 * To the whole second, in every implementation, and nothing if a number cannot
 * say it. Whatever was opened with the token ends then, so from then on it
 * opens nothing.
 */
export function signInEndOf(payload: unknown, config: JwtConfig): number | undefined {
  const end = Math.trunc(claim(payload, "exp") as number) + leewayOf(config);
  return Number.isSafeInteger(end) ? end : undefined;
}

/** Who issued a token, if it says so. */
export function issuerOf(payload: unknown): string | undefined {
  const issuer = claim(payload, "iss");
  return typeof issuer === "string" ? issuer : undefined;
}

/** Whether two principals are one person, whom one issuer knows by one name in one tenant. */
export const isSamePerson = (one: Principal, other: Principal): boolean =>
  nameOf(one) === nameOf(other) && one.issuer === other.issuer;

/** Refuse a token that is not valid yet. */
export function checkNbf(payload: unknown, now: number, leeway: number): void {
  const nbf = claim(payload, "nbf");
  // Without one there is no number to be below, and `null` is the epoch.
  if (now < (nbf as number) - leeway) {
    throw new JwtValidationError("token not yet valid");
  }
}

/** Refuse a token from another issuer, when one is configured. */
export function checkIssuer(payload: unknown, config: JwtConfig): void {
  if (config.issuer && claim(payload, "iss") !== config.issuer) {
    throw new JwtValidationError("invalid issuer");
  }
}

/** Refuse a token minted for another audience, when one is configured. */
export function checkAudience(payload: unknown, config: JwtConfig): void {
  if (!config.audience) {
    return;
  }
  const aud = claim(payload, "aud");
  // A token minted for several audiences is still minted for this one.
  if (Array.isArray(aud) ? !aud.includes(config.audience) : aud !== config.audience) {
    throw new JwtValidationError("invalid audience");
  }
}

/**
 * Validate the standard claims.
 *
 * The clock is a parameter rather than read here, so this is testable at a
 * fixed instant; the reference reads it directly and its own corpus has to
 * pin it from the outside.
 */
export function validateClaims(payload: unknown, config: JwtConfig, now: number = Date.now() / 1000): void {
  const leeway = leewayOf(config);
  checkExp(payload, now, leeway);
  checkNbf(payload, now, leeway);
  checkIssuer(payload, config);
  checkAudience(payload, config);
}

/**
 * Read a roles claim, which may be a list or a comma-separated string.
 *
 * Not split on spaces: that shape is a scope, read separately, and splitting
 * it here would turn one role into two.
 */
export function parseRolesClaim(raw: unknown): readonly string[] {
  if (typeof raw === "string") {
    return raw
      .split(",")
      .map((part) => part.trim())
      .filter((part) => part !== "");
  }
  if (Array.isArray(raw)) {
    return raw.map((role) => String(role));
  }
  return [];
}

/** Apply the deployment's group mapping, then its default. */
function applyRoleMap(roles: readonly string[], config: JwtConfig): readonly string[] {
  const roleMap = config.jwt_role_map;
  const mapped = roles.map((role) => (Object.hasOwn(roleMap, role) ? (roleMap[role] as string) : role));
  // A Cloudflare Access token carries no roles at all, so without a default
  // every such user would have none.
  return mapped.length > 0 ? mapped : [config.jwt_default_role || FALLBACK_ROLE];
}

/**
 * Derive the roles a token grants.
 *
 * The roles claim wins over the scope: both present means the deployment set
 * a roles claim, and that is the authoritative one.
 */
export function extractRoles(claims: unknown, config: JwtConfig): readonly string[] {
  let roles = parseRolesClaim(claimAt(claims, config.jwt_roles_claim));
  if (roles.length === 0) {
    const scope = claimAt(claims, config.jwt_scopes_claim);
    if (typeof scope === "string") {
      roles = scope.split(" ").filter((part) => part !== "");
    }
  }
  return applyRoleMap(roles, config);
}

/**
 * Whether a person's token has one of the addresses that `JWT_ADMIN_EMAILS` lists.
 *
 * Whole addresses are compared, in lower case. One that the identity provider
 * says it did not verify is anybody's, and a service has none.
 */
export function isAdminByAddress(claims: unknown, { jwt_admin_emails: admins }: JwtConfig): boolean {
  const email = claim(claims, "email");
  if (typeof email !== "string" || !isAscii(email) || claim(claims, "common_name")) {
    return false;
  }
  const isVerified = ["email_verified", "custom.email_verified"].every((name) =>
    [undefined, null, true, "true"].includes(claimAt(claims, name) as string),
  );
  return isVerified && admins.includes(pyStrip(email).toLowerCase());
}

/**
 * The single role a principal acts as.
 *
 * The strongest it holds, and viewer for anything this system does not know —
 * a role that cannot be recognised must not be treated as more than the
 * least.
 */
export function resolveRole(principal: Principal): string {
  const held = new Set(principal.roles);
  return KNOWN_ROLES.find((role) => held.has(role)) ?? FALLBACK_ROLE;
}

/**
 * Find the token on a request.
 *
 * The bearer header first, then the Cloudflare Access cookie — a browser
 * WebSocket cannot send custom headers, so on a WS upgrade the cookie is the
 * only mechanism there is. The header wins because it is what this request
 * presented, where the cookie is whatever the browser happened to hold.
 *
 * Total by design: it runs on the request path, where an exception would turn
 * a request that simply had no token into a 500.
 */
export function extractBearerOrCookie(request: unknown): string | undefined {
  // Whatever it is that has none throws below, and is a request without a token.
  const header = (name: string): string | null => (request as Request).headers.get(name);
  try {
    const authorization = String(header("Authorization"));
    if (authorization.toLowerCase().startsWith(BEARER_PREFIX)) {
      const token = authorization.slice(BEARER_PREFIX.length).trim();
      if (token !== "") {
        return token;
      }
    }
  } catch {
    // Falls through to the cookie, which may still carry one.
  }
  try {
    return readCookie(header("Cookie"), ACCESS_COOKIE);
  } catch {
    // No token, rather than a failed request.
  }
  return undefined;
}
