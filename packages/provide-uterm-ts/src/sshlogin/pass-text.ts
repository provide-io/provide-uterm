//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The text of a pass: three parts in base64url, two of them JSON objects.
 *
 * Every pass has one spelling that is taken, so that two servers never read two
 * things out of one. Port of the reading in `provide.uterm.server.gateway_pass`.
 */

import { ipAddress, ipToString, ipv4Mapped } from "../pycompat/index.ts";
import { isGatewayId, isSessionId } from "../serverconfig/index.ts";
import { hasHalfCharacter } from "./key-text.ts";

/** The scheme of the `Authorization` header that carries a pass. */
export const PASS_SCHEME = "UtermGateway";

/** The header of every pass. */
export const PASS_HEADER = { alg: "ES256", typ: "uterm-gateway+jwt" } as const;

/** The longest token that is read at all, in characters. */
export const MAX_PASS_CHARS = 4096;

/** The door a pass opens: asking for a key, the list of sessions, or one session. */
export type PassDoor = "key" | "sessions" | "open";

/** What a pass says. */
export interface GatewayPass {
  gateway: string;
  audience: string;
  issuedAt: number;
  expiresAt: number;
  passId: string;
  door: PassDoor;
  fingerprint: string;
  address: string;
  sessionId: string | null;
}

/** Why a pass opens nothing. For the log and the audit trail, never for who sent it. */
export type PassRefusal =
  | "credentials"
  | "malformed"
  | "header"
  | "claims"
  | "gateway"
  | "signature"
  | "audience"
  | "lifetime"
  | "not_yet"
  | "expired"
  | "before_start"
  | "door"
  | "session"
  | "rate"
  | "used"
  | "full";

/** What a request is answered with that is refused for anything but its pass. */
const OTHER_STATUSES: Partial<Record<PassRefusal, 429 | 503>> = {
  // The pass was good, and its gateway has asked too often in this second.
  rate: 429,
  // It may have been used before the server started. The next one is good.
  before_start: 503,
};

/**
 * A pass that opens nothing.
 *
 * `refused` is what it says once the signature has proved who made it. Before
 * that nothing in it is evidence, and there is none.
 */
export class PassRefusedError extends Error {
  readonly reason: PassRefusal;
  readonly refused: GatewayPass | undefined;
  /** What the request is answered with. */
  readonly status: 401 | 429 | 503;

  constructor(reason: PassRefusal, refused?: GatewayPass) {
    super(reason);
    this.reason = reason;
    this.refused = refused;
    this.status = OTHER_STATUSES[reason] ?? 401;
  }
}

/** A pass as it was sent, before anything in it is believed. */
export interface PassParts {
  /** What the signature is of. */
  signed: string;
  header: Record<string, unknown>;
  claims: Record<string, unknown>;
  signature: Buffer;
}

// At the start of a header, or of another one that a proxy has joined to it.
const SCHEME = new RegExp(`(?:^|,)[ \\t]*${PASS_SCHEME}(?:[ \\t,]|$)`, "i");
const CREDENTIALS = new RegExp(`^(?i:${PASS_SCHEME}) (([\\w-]+)\\.([\\w-]+))\\.([\\w-]+)$`);
const PASS_ID = /^[0-9a-f]{32}$/;
// 32 bytes in base64 without padding: the last character carries four bits.
const WRITTEN_FINGERPRINT =
  /(SHA256(?::|%3a)(?:[A-Z0-9+/]|%2[bf]){32})(?:[A-Z0-9+/]|%2[bf]){11}(?![A-Z0-9+/]|%2[bf])/gi;
const FINGERPRINT = /^SHA256:[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]$/;
const DOORS: readonly unknown[] = ["key", "sessions", "open"];

const CLAIMS = ["act", "aud", "exp", "fp", "iat", "ip", "iss", "jti"];
// Of a text that is JSON: its strings, whether one is a name, and what nests.
const JSON_TOKENS = /("(?:[^"\\]|\\.)*")(\s*:)?|[{}]/g;

/** Whether any of the `Authorization` headers is meant to be a pass. */
export function carriesPass(authorization: readonly string[]): boolean {
  return authorization.some((value) => SCHEME.test(value));
}

/** Whether `text` is the SHA-256 fingerprint of a key, as OpenSSH writes it. */
export function isFingerprint(text: string): boolean {
  return FINGERPRINT.test(text);
}

/**
 * `text` as a log takes it: the first 32 of the 43 characters of each key's fingerprint.
 *
 * All of one looks like a secret there. It may be percent-encoded, as in a path.
 */
export function legibleFingerprints(text: string): string {
  return text.replace(WRITTEN_FINGERPRINT, "$1...");
}

/** What base64url `text` spells, if it is the one way to spell it. */
function decode(text: string): Buffer {
  const data = Buffer.from(text, "base64url");
  if (data.toString("base64url") !== text) {
    throw new PassRefusedError("malformed");
  }
  return data;
}

/** Whether a name comes twice in one object of `json`, or half a character anywhere. */
function isAmbiguous(json: string): boolean {
  const objects: Set<string>[] = [];
  for (const [token, string, colon] of json.matchAll(JSON_TOKENS)) {
    if (string === undefined) {
      if (token === "{") {
        objects.push(new Set());
      } else {
        objects.pop();
      }
      continue;
    }
    const text = JSON.parse(string) as string;
    // What has a colon after it is in an object.
    const names = objects.at(-1) as Set<string>;
    if (hasHalfCharacter(text) || (colon !== undefined && names.has(text))) {
      return true;
    }
    if (colon !== undefined) {
      names.add(text);
    }
  }
  return false;
}

/** The JSON object that `data` is. A number that is not digits alone is null in it. */
function object(data: Buffer): Record<string, unknown> {
  const digits = (_name: string, value: unknown, context: { source: string }): unknown =>
    typeof value === "number" && !/^[0-9]+$/.test(context.source) ? null : value;
  let value: unknown;
  try {
    const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(data);
    // The reviver's third argument is ES2025's; `lib` does not declare it yet.
    const read = JSON.parse(text, digits as (name: string, value: unknown) => unknown) as unknown;
    value = isAmbiguous(text) ? undefined : read;
  } catch {
    // Then it is none.
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new PassRefusedError("malformed");
  }
  return value as Record<string, unknown>;
}

/**
 * Take the value of an `Authorization` header apart.
 *
 * @throws {PassRefusedError} If it is not spelt as a pass is.
 */
export function readPass(authorization: string): PassParts {
  const match = CREDENTIALS.exec(authorization);
  if (match === null || authorization.length > PASS_SCHEME.length + 1 + MAX_PASS_CHARS) {
    throw new PassRefusedError("malformed");
  }
  const [, signed, header, claims, signature] = match as unknown as [string, string, string, string, string];
  return { signed, header: object(decode(header)), claims: object(decode(claims)), signature: decode(signature) };
}

/** Whether `header` is that of a pass, with nothing added. */
export function isPassHeader(header: Record<string, unknown>): boolean {
  return (
    Object.keys(header).length === Object.keys(PASS_HEADER).length &&
    header.alg === PASS_HEADER.alg &&
    header.typ === PASS_HEADER.typ
  );
}

/**
 * Whether `text` is an IP address in its one short form, without a zone.
 *
 * An IPv4 address is written as one, never as the IPv6 address it maps to.
 */
function isAddress(text: string): boolean {
  const address = ipAddress(text);
  return (
    address !== undefined &&
    address.scopeId === undefined &&
    ipv4Mapped(address) === undefined &&
    ipToString(address) === text
  );
}

/** Whether `value` is a time that every port reads exactly. */
function isTime(value: unknown): value is number {
  return Number.isSafeInteger(value);
}

/**
 * What the claims of a pass say, if they are all there, no other is, and each
 * has its one form.
 *
 * @throws {PassRefusedError} Otherwise.
 */
export function readClaims(claims: Record<string, unknown>): GatewayPass {
  const { iss, aud, iat, exp, jti, act, fp, ip, sid } = claims;
  const names = act === "open" ? [...CLAIMS, "sid"] : CLAIMS;
  const complete = Object.keys(claims).length === names.length && names.every((name) => Object.hasOwn(claims, name));
  if (
    !complete ||
    !isTime(iat) ||
    !isTime(exp) ||
    typeof aud !== "string" ||
    typeof iss !== "string" ||
    !isGatewayId(iss) ||
    typeof jti !== "string" ||
    !PASS_ID.test(jti) ||
    !DOORS.includes(act) ||
    typeof fp !== "string" ||
    !isFingerprint(fp) ||
    typeof ip !== "string" ||
    !isAddress(ip) ||
    (sid !== undefined && (typeof sid !== "string" || !isSessionId(sid)))
  ) {
    throw new PassRefusedError("claims");
  }
  return {
    gateway: iss,
    audience: aud,
    issuedAt: iat,
    expiresAt: exp,
    passId: jti,
    door: act as PassDoor,
    fingerprint: fp,
    address: ip,
    sessionId: sid ?? null,
  };
}
