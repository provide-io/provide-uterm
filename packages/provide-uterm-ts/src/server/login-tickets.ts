//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * One-time loopback login tickets for browser authentication.
 *
 * Port of `provide.uterm.server.login_tickets`. Provides a bounded, short-TTL,
 * single-use in-memory ticket store and loopback-only exchange helpers for
 * `GET /app/?ticket=<t>`, `GET /auth/ticket?ticket=<t>`, and
 * `POST /auth/ticket`.
 */

import { randomBytes, timingSafeEqual } from "node:crypto";
import { cleanPath, UI_DEFAULTS } from "../serverconfig/index.ts";

/** Default lifetime of a login ticket, in seconds. */
export const DEFAULT_TICKET_TTL_S = 120;

/** Default maximum number of active tickets retained before evicting oldest. */
export const DEFAULT_MAX_TICKETS = 256;

/** Default cookie name used to store the exchanged bearer token. */
export const DEFAULT_TOKEN_COOKIE = "uterm_token";

interface TicketEntry {
  token: string;
  expiresAt: number;
}

/** Configuration for {@link LoginTicketStore}. */
export interface LoginTicketStoreOptions {
  /** Ticket lifetime in seconds. Must be positive. */
  ttlSeconds?: number | undefined;
  /** Maximum active tickets before oldest entries are evicted. Must be >= 1. */
  maxEntries?: number | undefined;
  /** Monotonic/wall clock in seconds. */
  clock?: (() => number) | undefined;
}

/**
 * Bounded, short-TTL, single-use in-memory login ticket store.
 *
 * Matches `provide.uterm.server.login_tickets.LoginTicketStore`:
 * - 32 random bytes encoded as base64url
 * - 120s default TTL
 * - 256 default max entries, evicting oldest on overflow
 * - Constant-time, atomic single-use `consume()`
 */
export class LoginTicketStore {
  private readonly ttlS: number;
  private readonly maxEntries: number;
  private readonly clock: () => number;
  private readonly entries = new Map<string, TicketEntry>();

  constructor(options: LoginTicketStoreOptions = {}) {
    const ttlSeconds = options.ttlSeconds ?? DEFAULT_TICKET_TTL_S;
    const maxEntries = options.maxEntries ?? DEFAULT_MAX_TICKETS;
    if (!Number.isFinite(ttlSeconds) || ttlSeconds <= 0) {
      throw new RangeError("ttlSeconds must be positive");
    }
    if (!Number.isInteger(maxEntries) || maxEntries < 1) {
      throw new RangeError("maxEntries must be >= 1");
    }
    this.ttlS = ttlSeconds;
    this.maxEntries = maxEntries;
    this.clock = options.clock ?? (() => performance.now() / 1000);
  }

  /** Configured ticket lifetime in seconds. */
  get ttlSeconds(): number {
    return this.ttlS;
  }

  /** Number of currently unexpired tickets in the store. */
  get size(): number {
    this.purgeExpired(this.clock());
    return this.entries.size;
  }

  private purgeExpired(now: number): void {
    for (const [key, entry] of this.entries) {
      if (entry.expiresAt <= now) {
        this.entries.delete(key);
      }
    }
  }

  /** Issue a fresh single-use ticket bound to `token`. */
  issue(token: string): string {
    const clean = token.trim();
    if (clean === "") {
      throw new Error("token must be non-empty");
    }
    const now = this.clock();
    const ticket = randomBytes(32).toString("base64url");
    this.purgeExpired(now);
    while (this.entries.size >= this.maxEntries) {
      const oldest = this.entries.keys().next().value as string;
      this.entries.delete(oldest);
    }
    this.entries.set(ticket, { token: clean, expiresAt: now + this.ttlS });
    return ticket;
  }

  /** Atomically validate (constant-time) and consume `candidate`. */
  consume(candidate: string | null | undefined): string | undefined {
    const clean = (candidate ?? "").trim();
    if (clean === "") {
      return undefined;
    }
    const now = this.clock();
    this.purgeExpired(now);
    const candidateBuf = Buffer.from(clean, "utf8");
    let matchedKey: string | undefined;
    for (const storedKey of this.entries.keys()) {
      const storedBuf = Buffer.from(storedKey, "utf8");
      if (storedBuf.length === candidateBuf.length && timingSafeEqual(storedBuf, candidateBuf)) {
        matchedKey = storedKey;
      }
    }
    if (matchedKey === undefined) {
      return undefined;
    }
    const entry = this.entries.get(matchedKey) as TicketEntry;
    this.entries.delete(matchedKey);
    return entry.token;
  }
}

/** Parse dotted-decimal IPv4 into 4 octets, or undefined if invalid. */
function parseIpv4Octets(text: string): [number, number, number, number] | undefined {
  const parts = text.split(".");
  if (parts.length !== 4) {
    return undefined;
  }
  const octets: number[] = [];
  for (const part of parts) {
    if (!/^(?:0|[1-9]\d{0,2})$/.test(part)) {
      return undefined;
    }
    const value = Number(part);
    if (value > 255) {
      return undefined;
    }
    octets.push(value);
  }
  return octets as [number, number, number, number];
}

/** Parse an IPv6 address (with optional embedded IPv4 suffix) into 8 16-bit groups. */
function parseIpv6Groups(text: string): number[] | undefined {
  if (!text.includes(":")) {
    return undefined;
  }
  let normalized = text;
  const lastColon = normalized.lastIndexOf(":");
  const tail = normalized.slice(lastColon + 1);
  if (tail.includes(".")) {
    const octets = parseIpv4Octets(tail);
    if (octets === undefined) {
      return undefined;
    }
    const hi = ((octets[0] << 8) | octets[1]).toString(16);
    const lo = ((octets[2] << 8) | octets[3]).toString(16);
    normalized = `${normalized.slice(0, lastColon + 1)}${hi}:${lo}`;
  }

  const halves = normalized.split("::");
  if (halves.length > 2) {
    return undefined;
  }
  const parseSide = (side: string): number[] | undefined => {
    if (side === "") {
      return [];
    }
    const parts = side.split(":");
    const groups: number[] = [];
    for (const part of parts) {
      if (!/^[0-9a-f]{1,4}$/.test(part)) {
        return undefined;
      }
      groups.push(Number.parseInt(part, 16));
    }
    return groups;
  };

  if (halves.length === 1) {
    const groups = parseSide(halves[0] as string);
    return groups !== undefined && groups.length === 8 ? groups : undefined;
  }

  const left = parseSide(halves[0] as string);
  const right = parseSide(halves[1] as string);
  if (left === undefined || right === undefined) {
    return undefined;
  }
  const missing = 8 - (left.length + right.length);
  if (missing < 1) {
    return undefined;
  }
  return [...left, ...new Array<number>(missing).fill(0), ...right];
}

/** Return true iff `host` is a loopback IP address (`127.0.0.0/8`, `::1`, `::ffff:127.x`) or `localhost`. */
export function isLoopbackPeer(host: string | null | undefined): boolean {
  const text = (host ?? "")
    .trim()
    .toLowerCase()
    .replace(/^\[|\]$/g, "");
  if (text === "") {
    return false;
  }
  if (text === "localhost") {
    return true;
  }
  const ipv4 = parseIpv4Octets(text);
  if (ipv4 !== undefined) {
    return ipv4[0] === 127;
  }
  const ipv6 = parseIpv6Groups(text);
  if (ipv6 === undefined) {
    return false;
  }
  const leadingFiveZero = ipv6[0] === 0 && ipv6[1] === 0 && ipv6[2] === 0 && ipv6[3] === 0 && ipv6[4] === 0;
  if (!leadingFiveZero) {
    return false;
  }
  // ::1
  if (ipv6[5] === 0 && ipv6[6] === 0 && ipv6[7] === 1) {
    return true;
  }
  // ::ffff:127.0.0.0/104
  return ipv6[5] === 0xffff && (ipv6[6] as number) >> 8 === 127;
}

/** Return true iff the direct TCP peer is loopback and no forwarding headers are set. */
export function isLoopbackRequest(request: Request, clientAddress?: string | null): boolean {
  if ((request.headers.get("x-forwarded-for") ?? "") !== "" || (request.headers.get("forwarded") ?? "") !== "") {
    return false;
  }
  return isLoopbackPeer(clientAddress);
}

/** Route/link mount prefix: `/` becomes `""`, everything else keeps its normalised path. */
export function mountPrefix(appPath: string = UI_DEFAULTS.appPath): string {
  const cleaned = cleanPath(appPath, UI_DEFAULTS.appPath);
  return cleaned === "/" ? "" : cleaned;
}

/** Whether `path` matches the app mount path (`{prefix}` or `{prefix}/`) for `?ticket=` interception. */
export function isAppTicketExchangePath(path: string, appPath: string = UI_DEFAULTS.appPath): boolean {
  const prefix = mountPrefix(appPath);
  return path === (prefix || "/") || path === `${prefix}/`;
}

/** Options for exchanging a one-time ticket for an auth cookie redirect. */
export interface TicketExchangeOptions {
  store: LoginTicketStore;
  clientAddress?: string | null | undefined;
  appPath?: string | undefined;
  tokenCookie?: string | undefined;
}

/**
 * Exchange a one-time ticket for a `303` redirect to `/app/` with an
 * `HttpOnly; SameSite=Strict; Path=/` cookie.
 *
 * Returns `403` if not a direct loopback request, `401` if invalid/expired/reused.
 */
export function exchangeLoginTicketResponse(
  request: Request,
  ticket: string,
  options: TicketExchangeOptions,
): Response {
  if (!isLoopbackRequest(request, options.clientAddress)) {
    return Response.json({ detail: "forbidden" }, { status: 403 });
  }
  const token = options.store.consume(ticket);
  if (token === undefined) {
    return Response.json({ detail: "invalid or expired ticket" }, { status: 401 });
  }
  const prefix = mountPrefix(options.appPath);
  const target = prefix !== "" ? `${prefix}/` : "/";
  const cookieName = options.tokenCookie ?? DEFAULT_TOKEN_COOKIE;
  const secure = new URL(request.url).protocol === "https:" ? "; Secure" : "";
  const cookie = `${cookieName}=${token}; HttpOnly; SameSite=Strict; Path=/${secure}`;
  return new Response(null, {
    status: 303,
    headers: {
      Location: target,
      "Cache-Control": "no-store",
      "Set-Cookie": cookie,
    },
  });
}
