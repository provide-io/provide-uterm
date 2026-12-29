//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The pass an SSH gateway makes for one request, and what a server believes of it.
 *
 * A pass is a JWT that opens one door once: it says which gateway asks, which
 * SSH key a person has proved to it, and from where. It never says who the
 * person is or what they may do. Port of the Python module
 * `provide.uterm.server.gateway_pass`; the design is
 * `docs/decisions/ard-ssh-gateway-login.md`, and the corpus `gatewaypass` holds every
 * port to the answers given here.
 */

import { type KeyObject, randomBytes, sign, verify } from "node:crypto";
import { ipAddress, ipToString, PY_SPACE_CLASS } from "../pycompat/index.ts";
import {
  type GatewayPass,
  isPassHeader,
  PASS_HEADER,
  PASS_SCHEME,
  type PassDoor,
  type PassRefusal,
  PassRefusedError,
  readClaims,
  readPass,
} from "./pass-text.ts";

/** Where a person registers a key. A gateway names it, and does not know where the server has its other pages. */
export const KEYS_PAGE = "/app/ssh-keys";

/** How long a gateway's own passes are good for, in seconds. */
export const PASS_LIFETIME_S = 30;
/** The longest a pass may be good for. */
export const MAX_PASS_LIFETIME_S = 60;
/** The most that a clock may be off by. */
export const MAX_PASS_SKEW_S = 15;
/**
 * How far a gateway's clock may be ahead of the server's.
 *
 * It is short, because that is how long a server takes no pass after its start.
 */
export const MAX_PASS_AHEAD_S = 3;
/** The used passes that are remembered at once. */
export const MAX_USED_PASSES = 100_000;

const SIGNATURE_BYTES = 64;
/** The two numbers of a signature one after the other, not wrapped in DER. */
const DSA_ENCODING = "ieee-p1363";

const URL_FORM = new RegExp(
  `^(https?)://(\\[[0-9a-f:.]+\\]|[a-z0-9._-]+)(?::([0-9]{1,5}))?(?:/(?:(?!${PY_SPACE_CLASS})[^?#\\\\])*)?$`,
  "i",
);
const LOOPBACK: readonly string[] = ["localhost", "127.0.0.1", "[::1]"];

/**
 * The origin of `url`, which is what a pass for that server names.
 *
 * Lower case, without the port its scheme has anyway; an IPv6 address in its
 * shortest form.
 *
 * @throws {Error} If it cannot be read, or holds a password, a query or a
 *   fragment. It is not quoted.
 */
export function passAudience(url: string): string {
  const match = URL_FORM.exec(url);
  if (match === null) {
    throw new Error("must be an http(s) URL without a user, a query or a fragment");
  }
  // The port alone may be missing.
  const [, scheme, host, written] = match.map((part) => part?.toLowerCase()) as [string, string, string, string?];
  let name = host;
  if (host.startsWith("[")) {
    const address = ipAddress(host.slice(1, -1));
    if (address?.version !== 6) {
      throw new Error("holds an IPv6 address that is none");
    }
    name = `[${ipToString(address)}]`;
  }
  const usual = scheme === "http" ? 80 : 443;
  const port = written === undefined ? usual : Number(written);
  if (port < 1 || port > 65535) {
    throw new Error("holds a port that is none");
  }
  return port === usual ? `${scheme}://${name}` : `${scheme}://${name}:${port}`;
}

/** Whether a pass may travel to `origin`: over TLS, or not leave this machine. */
export function isSafeOrigin(origin: string): boolean {
  return (
    origin.startsWith("https://") ||
    LOOPBACK.some((host) => origin === `http://${host}` || origin.startsWith(`http://${host}:`))
  );
}

/** What a gateway asks for with a pass. */
export interface PassRequest {
  gateway: string;
  audience: string;
  door: PassDoor;
  fingerprint: string;
  address: string;
  /** The session, at the door `open` alone. */
  sessionId?: string;
  /** Seconds since the epoch. */
  now: number;
}

/** The value of the `Authorization` header for one request. */
export function makePass(key: KeyObject, request: PassRequest): string {
  const issuedAt = Math.floor(request.now);
  const claims = {
    iss: request.gateway,
    aud: request.audience,
    iat: issuedAt,
    exp: issuedAt + PASS_LIFETIME_S,
    jti: randomBytes(16).toString("hex"),
    act: request.door,
    fp: request.fingerprint,
    ip: request.address,
    // Left out where there is none.
    sid: request.sessionId,
  };
  const signed = [PASS_HEADER, claims].map((part) => Buffer.from(JSON.stringify(part)).toString("base64url")).join(".");
  const signature = sign("sha256", Buffer.from(signed), { key, dsaEncoding: DSA_ENCODING });
  return `${PASS_SCHEME} ${signed}.${signature.toString("base64url")}`;
}

/**
 * The ids of the passes that were used, each until its pass has expired.
 *
 * It never drops one that is still good: when it is full, there is no room for
 * another.
 */
export class UsedPasses {
  readonly #limit: number;
  readonly #ids = new Set<string>();
  /** By the second they expire in: as many as a pass can be good for, skew included. */
  readonly #byExpiry = new Map<number, string[]>();

  constructor(limit: number = MAX_USED_PASSES) {
    this.#limit = limit;
  }

  get size(): number {
    return this.#ids.size;
  }

  /** Take note of a pass that expires at the whole second `until`; the reason if it cannot be used. */
  use(passId: string, until: number, now: number): PassRefusal | undefined {
    for (const [expiry, ids] of this.#byExpiry) {
      if (expiry <= now) {
        this.#byExpiry.delete(expiry);
        for (const id of ids) {
          this.#ids.delete(id);
        }
      }
    }
    if (this.#ids.has(passId)) {
      return "used";
    }
    if (this.#ids.size >= this.#limit) {
      return "full";
    }
    this.#ids.add(passId);
    const others = this.#byExpiry.get(until);
    if (others === undefined) {
      this.#byExpiry.set(until, [passId]);
    } else {
      others.push(passId);
    }
    return undefined;
  }
}

/** What a server holds the passes against. */
export interface PassVerifierOptions {
  /** The keys of the gateways, by their names. */
  gateways: ReadonlyMap<string, KeyObject>;
  /** The origin of this server. */
  audience: string;
  clockSkewS: number;
  /** When this server began, in seconds since the epoch. */
  startedAt: number;
  /**
   * Whether a gateway may have another lookup now.
   *
   * It is asked once a pass has proved good, and before the pass counts as
   * used, so that no gateway can fill the table of used ones for the others.
   */
  allow: (gateway: string) => boolean;
  used?: UsedPasses;
}

/** The request that brings a pass. */
export interface PassBearer {
  /** Every `Authorization` header it has. */
  authorization: readonly string[];
  /** Whether a cookie or an API key came with it. */
  otherCredentials: boolean;
  door: PassDoor;
  /** The session it asks for, if it is one that asks for a session. */
  sessionId: string | null;
  /** Seconds since the epoch. */
  now: number;
}

/** Judges the passes of the configured gateways for one server. */
export class PassVerifier {
  readonly #options: PassVerifierOptions;
  readonly #skew: number;
  readonly #ahead: number;
  readonly #first: number;
  readonly #used: UsedPasses;

  constructor(options: PassVerifierOptions) {
    this.#options = options;
    this.#skew = Math.min(Math.max(options.clockSkewS, 0), MAX_PASS_SKEW_S);
    this.#ahead = Math.min(this.#skew, MAX_PASS_AHEAD_S);
    // One that says so, or later, cannot have been used before the start.
    this.#first = options.startedAt + this.#ahead;
    this.#used = options.used ?? new UsedPasses();
  }

  /**
   * The pass `bearer` brings, if it opens that door now.
   *
   * @throws {PassRefusedError} If it does not.
   */
  verify(bearer: PassBearer): GatewayPass {
    const [authorization, ...more] = bearer.authorization;
    if (authorization === undefined || more.length > 0 || bearer.otherCredentials) {
      throw new PassRefusedError("credentials");
    }
    const { signed, header, claims, signature } = readPass(authorization);
    if (!isPassHeader(header)) {
      throw new PassRefusedError("header");
    }
    const said = readClaims(claims);
    const key = this.#options.gateways.get(said.gateway);
    if (key === undefined) {
      throw new PassRefusedError("gateway");
    }
    if (
      signature.length !== SIGNATURE_BYTES ||
      !verify("sha256", Buffer.from(signed), { key, dsaEncoding: DSA_ENCODING }, signature)
    ) {
      throw new PassRefusedError("signature");
    }
    const until = said.expiresAt + this.#skew;
    const reason =
      this.#complaint(said, bearer, until) ??
      (this.#options.allow(said.gateway) ? this.#used.use(said.passId, until, bearer.now) : "rate");
    if (reason !== undefined) {
      throw new PassRefusedError(reason, said);
    }
    return said;
  }

  /** Why a pass that is signed does not open the door now. */
  #complaint(said: GatewayPass, bearer: PassBearer, until: number): PassRefusal | undefined {
    const lifetime = said.expiresAt - said.issuedAt;
    if (said.audience !== this.#options.audience) {
      return "audience";
    }
    if (lifetime < 1 || lifetime > MAX_PASS_LIFETIME_S) {
      return "lifetime";
    }
    if (said.issuedAt > bearer.now + this.#ahead) {
      return "not_yet";
    }
    if (bearer.now >= until) {
      return "expired";
    }
    if (said.issuedAt < this.#first) {
      // It may have been used already, and the table of used ones begins empty.
      return "before_start";
    }
    if (said.door !== bearer.door) {
      return "door";
    }
    return said.sessionId === bearer.sessionId ? undefined : "session";
  }
}
