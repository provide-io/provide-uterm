//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How a Durable Object decides what a caller may do.
 *
 * Port of the auth mixin in
 * `provide.uterm.cloudflare.do.session_runtime.auth`. A share cookie first,
 * then a JWT, then the session's own ownership.
 *
 * The reference reaches these through `self`; here the state a decision needs
 * is a parameter, which is what makes each of them assertable on its own.
 */

import { getLogger } from "@provide-io/telemetry";
import { digestsMatch } from "../serverauth/digests.ts";
import { verifyToken } from "../serverauth/index.ts";
import { diagnosticCode } from "../telemetry/error-code.ts";
import type { BrowserRole } from "./attachment.ts";
import type { CloudflareConfig, JwtConfig } from "./config.ts";
import { readCookie } from "./http.ts";
import {
  extractBearerOrCookie,
  isAdminOf,
  isOwnerOf,
  JwtValidationError,
  type Principal,
  reaches,
  resolveRole,
} from "./jwt.ts";
import type { SessionMeta } from "./registry.ts";
import type { SessionEntry } from "./session-entry.ts";
import { isAShell } from "./session-id.ts";

/** The roles a share cookie can carry. */
const CONTROL_ROLE = "admin";
const SHARE_ROLE = "viewer";

/** What a caller gets with no usable credential at all. */
const FALLBACK_ROLE = "viewer";

/** The auth modes that admit everybody. */
const OPEN_MODES: ReadonlySet<string> = new Set(["none", "dev"]);

/** The cookie a share link sets, named for the session it is for. */
export function shareCookieName(workerId: string): string {
  return `uterm_tunnel_${workerId}`;
}

/** What the session knows about itself. */
export interface SessionAuthContext {
  workerId: string;
  jwt: JwtConfig;
  /** The digest of the control token, if one was issued. */
  controlTokenHash?: string | undefined;
  /** The digest of the share token, if one was issued. */
  shareTokenHash?: string | undefined;
  /** The registry could not be asked, so whether these are the tokens is open. */
  unreadable?: boolean | undefined;
  /** When the tunnel's tokens stop authorising, in seconds. */
  expiresAt?: number | undefined;
  /** The address the tokens were issued to, when the tunnel binds them. */
  issuedIp?: string | undefined;
  /** Whether tokens are bound to the address that requested them. */
  ipBinding?: boolean | undefined;
  /** The session's owner, if it has one. */
  owner?: string | undefined;
  /** The tenant that the session is of, if any. */
  tenantId?: string | undefined;
  /** Who may see it, if anybody said what the session is. */
  visibility?: string | undefined;
}

/** A request, as much of one as these decisions read. */
export interface AuthRequest {
  headers: Pick<Headers, "get">;
}

/** What a decision about a caller of a session is made from. */
export function sessionAuthContext(
  workerId: string,
  { jwt, tunnel_ip_binding }: CloudflareConfig,
  { controlTokenHash, shareTokenHash, expiresAt, issuedIp, unreadable }: SessionEntry,
  { owner, tenant_id, visibility }: Pick<SessionMeta, "owner" | "tenant_id" | "visibility"> = {},
): SessionAuthContext {
  return {
    workerId,
    jwt,
    // No link opens a shell.
    ...(isAShell(workerId) ? {} : { controlTokenHash, shareTokenHash }),
    unreadable,
    expiresAt,
    issuedIp,
    ipBinding: tunnel_ip_binding,
    owner: owner ?? undefined,
    tenantId: tenant_id ?? undefined,
    visibility,
  };
}

/**
 * Whether a tunnel's tokens are good for a caller, whichever of them it is.
 *
 * They run out together, and are good only from the address that asked for them
 * where the deployment says so. One that recorded no address has nothing to
 * compare with.
 */
const takesTokensFrom = (
  request: AuthRequest,
  { expiresAt, issuedIp, ipBinding }: Pick<SessionAuthContext, "expiresAt" | "issuedIp" | "ipBinding">,
  now: number,
): boolean =>
  now <= (expiresAt ?? Number.POSITIVE_INFINITY) &&
  (!(ipBinding && issuedIp) || request.headers.get("CF-Connecting-IP") === issuedIp);

/**
 * What a worker came with: the deployment's worker token, or that of this session's tunnel.
 *
 * Only the latter is written down, for only that can be taken back.
 *
 * @returns Nothing for whoever has neither.
 */
export function workerOf(
  request: AuthRequest,
  config: CloudflareConfig,
  { workerTokenHash, expiresAt, issuedIp }: SessionEntry,
  now: number,
): Visitor | undefined {
  const token = extractBearerOrCookie(request);
  if (token === undefined) {
    return undefined;
  }
  if (digestsMatch(token, config.worker_bearer_token as string)) {
    return {};
  }
  const isTunnels =
    workerTokenHash !== undefined &&
    verifyToken(token, workerTokenHash) &&
    takesTokensFrom(request, { expiresAt, issuedIp, ipBinding: config.tunnel_ip_binding }, now);
  return isTunnels ? { tunnel: workerTokenHash } : undefined;
}

/**
 * The role a share cookie grants, if any.
 *
 * The cookie names the session it is for, so a token issued for one session
 * cannot authorise another — a browser holding several is not a browser that
 * may use any of them anywhere.
 *
 * Both the expiry and the address binding are checked here as well as at the
 * Worker, because a Durable Object is reachable directly.
 */
export function shareRoleForRequest(
  request: AuthRequest,
  context: SessionAuthContext,
  now: number,
): string | undefined {
  const token = readCookie(request.headers.get("Cookie"), shareCookieName(context.workerId));
  if (token === undefined) {
    return undefined;
  }

  // Compared against digests, not tokens: the object holds hashes so that a
  // disclosure leaks nothing usable.
  let role: string | undefined;
  if (context.controlTokenHash !== undefined && verifyToken(token, context.controlTokenHash)) {
    role = CONTROL_ROLE;
  } else if (context.shareTokenHash !== undefined && verifyToken(token, context.shareTokenHash)) {
    role = SHARE_ROLE;
  }

  // A cookie outliving its tunnel would keep a revoked share working against
  // the object directly.
  return takesTokensFrom(request, context, now) ? role : undefined;
}

/** How a caller's token is turned into a principal. */
export type PrincipalDecoder = (token: string, config: JwtConfig) => Promise<Principal>;

/**
 * Raise an owner to operator.
 *
 * A floor, not an assignment: an admin stays admin. Without it an owner
 * holding a viewer token could read their own session through the visibility
 * check and be refused every mutation on it.
 */
export function elevateOwner(jwtRole: string, owner: string | undefined, subject: string): string {
  if (jwtRole === CONTROL_ROLE) {
    return CONTROL_ROLE;
  }
  // An owner recorded as nothing is not an owner, and a subject of nothing
  // does not match one.
  return owner !== "" && subject === owner ? "operator" : jwtRole;
}

/** The session that a decision is about, as whoever is of a tenant is judged by it. */
export const sessionOf = ({ workerId, owner, tenantId, visibility }: SessionAuthContext) => ({
  session_id: workerId,
  tenant_id: tenantId,
  owner,
  visibility,
});

/**
 * Whose token a request carries, if it is anybody's.
 *
 * Nobody in an open mode: there is no subject to speak of, and inventing one
 * would make every session look owned. Only a token that is not valid is
 * nobody's. That the keys cannot be fetched, say, propagates, so the caller
 * answers 5xx rather than taking somebody for one who did not sign in.
 */
export async function whoSignedIn(
  request: AuthRequest,
  { jwt }: SessionAuthContext,
  decode: PrincipalDecoder,
): Promise<Principal | undefined> {
  const token = OPEN_MODES.has(jwt.mode) ? undefined : extractBearerOrCookie(request);
  if (token === undefined) {
    return undefined;
  }
  try {
    return await decode(token, jwt);
  } catch (error) {
    if (error instanceof JwtValidationError) {
      return undefined;
    }
    throw error;
  }
}

/** The link that somebody came with. */
export interface Link {
  /** What it lets its holder do. */
  role: BrowserRole;
  /** The digest of the token that it was exchanged for. */
  digest: string;
  /** When that ends, in seconds since the epoch, if it does. */
  expiresAt?: number | undefined;
}

/** What somebody came with: who they signed in as, a link to the session, both or neither. */
export interface Visitor {
  principal?: Principal | undefined;
  link?: Link | undefined;
  /** The digest of the tunnel's own token, for a worker that came with that. */
  tunnel?: string | undefined;
}

/**
 * Whether a link is good as long as the session has the token it was exchanged for, and that lasts.
 *
 * That the registry does not answer says nothing against it.
 */
export const isLinkGood = (link: Link, context: SessionAuthContext, now: number): boolean =>
  now <= (link.expiresAt ?? Number.POSITIVE_INFINITY) &&
  (context.unreadable === true ||
    link.digest === (link.role === CONTROL_ROLE ? context.controlTokenHash : context.shareTokenHash));

/** What a request was sent with. */
export async function visitorOf(
  request: AuthRequest,
  context: SessionAuthContext,
  decode: PrincipalDecoder,
  now: number,
): Promise<Visitor> {
  const role = shareRoleForRequest(request, context, now) as BrowserRole | undefined;
  const digest = role === CONTROL_ROLE ? context.controlTokenHash : context.shareTokenHash;
  const link = role && { role, digest: digest as string, expiresAt: context.expiresAt };
  const signedIn = whoSignedIn(request, context, decode).catch((error: unknown) => {
    if (link === undefined) {
      throw error;
    }
    // The link was good before they signed in, and is no worse now.
    getLogger("provide.uterm.cloudflare").warn({ error: diagnosticCode(error) }, "worker_link_verification_failed");
    return undefined;
  });
  const principal = await signedIn;
  return {
    link,
    // The strongest role stands for all, for it is written down who has something open.
    principal: principal && { ...principal, roles: [resolveRole(principal)] },
  };
}

/**
 * The role somebody acts with at the terminal.
 *
 * Who holds a link to the session besides signing in has the higher role of
 * the two. Who is of another tenant, or let in by the link alone, at most looks
 * on by themselves. Everybody who gets here
 * may look on at least, so this is role extraction rather than authentication.
 */
export function roleOf({ principal, link }: Visitor, context: SessionAuthContext): BrowserRole {
  if (OPEN_MODES.has(context.jwt.mode) || link?.role === CONTROL_ROLE) {
    return CONTROL_ROLE;
  }
  const session = sessionOf(context);
  if (principal === undefined || !reaches(principal, session)) {
    return FALLBACK_ROLE;
  }
  if (isAdminOf(principal, session)) {
    return CONTROL_ROLE;
  }
  const own = elevateOwner(resolveRole(principal), context.owner, principal.subjectId) as BrowserRole;
  const { visibility } = context;
  const isLetIn = visibility === "public" || visibility === "operator" || isOwnerOf(principal, session);
  return isLetIn ? own : FALLBACK_ROLE;
}
