//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The JWT the server authenticates every request with.
 *
 * Port of the slice of PyJWT that `provide.uterm.server.auth` drives:
 * `jwt.decode(token, key, algorithms=..., issuer=..., audience=...,
 * leeway=..., options={"require": ["sub", "exp"]})`.
 *
 * Written out rather than taken from a library because the *refusals* are the
 * contract. Every one of the ways a token can be wrong — expired, signed by
 * somebody else, minted for another audience, carrying an algorithm the
 * deployment did not allow — has to be caught here, and `serverjwt_golden`
 * records what the reference does with each of them. A validator that agreed
 * about the accepting case and differed about one refusing case would be an
 * authentication bypass that every conformance scenario passes.
 *
 * `code` on a refusal is PyJWT's own exception class name, so the corpus
 * compares refusal *kinds* and not merely the fact of one.
 */

import { hmac } from "@noble/hashes/hmac.js";
import { sha256 } from "@noble/hashes/sha2.js";
import { parseJson } from "../control-channel/index.ts";
import { pyInt } from "../pycompat/index.ts";
import { JwtError } from "./jwt-error.ts";
import { type PublishedKey, signatureHolds } from "./signature-key.ts";

export { JwtError } from "./jwt-error.ts";

/** How a token is read. Mirrors the reference's `jwt.decode` arguments. */
export interface JwtDecodeOptions {
  /** The shared secret or the text of a public key, or a key out of a key set. */
  key: string | PublishedKey;
  /** The algorithms this deployment allows, from `auth.jwt_algorithms`. */
  algorithms: readonly string[];
  /** The issuer every token must name, or nothing to accept any. */
  issuer?: string | undefined;
  /** The audience every token must name, or nothing to accept any. */
  audience?: string | undefined;
  /** Clock skew tolerated either side, in seconds. */
  leeway?: number | undefined;
  /** Claims that must be present and non-null. */
  require?: readonly string[] | undefined;
  /** The current time in seconds. The runtime's clock unless a test says otherwise. */
  now?: (() => number) | undefined;
}

/** The claims of a token that verified. */
export type JwtClaims = Record<string, unknown>;

/** The only algorithm this server signs with. */
const HS256 = "HS256";

/** Base64url with the padding stripped, as a JWT segment is written. */
function b64urlEncode(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString("base64url");
}

/**
 * Sign a claim set as an HS256 token.
 *
 * Byte-for-byte what `jwt.encode(claims, secret, algorithm="HS256")` produces:
 * the header's two keys sorted (the reference's `sort_headers` default), the
 * claims in the order they were written, both serialised without spaces. The
 * corpus holds tokens minted by the reference, so an encoder that differed
 * anywhere — a space, a key order — would be visible rather than assumed.
 */
export function encodeJwt(claims: JwtClaims, secret: string): string {
  const bytes = new TextEncoder();
  const header = b64urlEncode(bytes.encode(JSON.stringify({ alg: HS256, typ: "JWT" })));
  const payload = b64urlEncode(bytes.encode(JSON.stringify(claims)));
  const signature = hmac(sha256, bytes.encode(secret), bytes.encode(`${header}.${payload}`));
  return `${header}.${payload}.${b64urlEncode(signature)}`;
}

/** The characters a base64url segment may hold, and the padding some issuers put behind them. */
const BASE64URL_SEGMENT = /^([A-Za-z0-9_-]*)(={0,2})$/;

/**
 * Decode one segment, refusing anything that is not canonical base64url.
 *
 * As PyJWT's `_decode_base64url_segment`, which does not lean on the lenient
 * decoder of the standard library: a segment is refused as `Invalid <what>
 * padding` when its length leaves a lone trailing character, when it holds
 * anything outside the url-safe alphabet, when it is padded and not to four, or
 * when it does not re-encode to itself, so that its last character carries bits
 * past the last whole byte.
 */
function segment(text: string, what: string): Uint8Array {
  const [, digits, padding] = BASE64URL_SEGMENT.exec(text) ?? [];
  const decoded = Buffer.from(digits ?? "", "base64url");
  if (digits === undefined || b64urlEncode(decoded) !== digits || (padding !== "" && text.length % 4 !== 0)) {
    throw new JwtError("DecodeError", `Invalid ${what} padding`);
  }
  return decoded;
}

/** Parse one decoded segment as JSON, in PyJWT's two-step wording. */
function jsonSegment(bytes: Uint8Array, what: string): unknown {
  let parsed: unknown;
  try {
    parsed = parseJson(new TextDecoder("utf-8", { fatal: true }).decode(bytes)) as unknown;
  } catch (error) {
    throw new JwtError("DecodeError", `Invalid ${what} string: ${(error as Error).message}`);
  }
  // A header or payload that is a list, a number or a string parses fine and
  // is still not a claim set.
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new JwtError("DecodeError", `Invalid ${what} string: must be a json object`);
  }
  return parsed;
}

/** The three segments, split the way the reference splits them. */
function split(token: string): [string, string, string] {
  // Not `token.split(".")`: the reference takes the signature off the end and
  // the header off the front, so a fourth segment lands *inside* the payload
  // and is refused as bad padding rather than as a missing segment.
  const lastDot = token.lastIndexOf(".");
  const firstDot = token.indexOf(".");
  if (lastDot === -1 || firstDot === lastDot) {
    throw new JwtError("DecodeError", "Not enough segments");
  }
  return [token.slice(0, firstDot), token.slice(firstDot + 1, lastDot), token.slice(lastDot + 1)];
}

/** Read a claim as an integer, as the reference's `int(...)` does. */
function integerClaim(value: unknown, code: string, message: string): number {
  const number = pyInt(value);
  if (number === undefined || !Number.isFinite(number)) {
    throw new JwtError(code, message);
  }
  return number;
}

/** Every claim the caller said must be there, checked before any of them is read. */
function requiredClaims(claims: JwtClaims, required: readonly string[]): void {
  for (const name of required) {
    if (claims[name] === undefined || claims[name] === null) {
      throw new JwtError("MissingRequiredClaimError", `Token is missing the "${name}" claim`);
    }
  }
}

/** The `iat`, `nbf` and `exp` checks, in the order the reference runs them. */
function timeClaims(claims: JwtClaims, now: number, leeway: number): void {
  if ("iat" in claims) {
    const iat = integerClaim(claims.iat, "InvalidIssuedAtError", "Issued At claim (iat) must be an integer.");
    if (iat > now + leeway) {
      throw new JwtError("ImmatureSignatureError", "The token is not yet valid (iat)");
    }
  }
  if ("nbf" in claims) {
    const nbf = integerClaim(claims.nbf, "DecodeError", "Not Before claim (nbf) must be an integer.");
    if (nbf > now + leeway) {
      throw new JwtError("ImmatureSignatureError", "The token is not yet valid (nbf)");
    }
  }
  if ("exp" in claims) {
    const exp = integerClaim(claims.exp, "DecodeError", "Expiration Time claim (exp) must be an integer.");
    if (exp <= now - leeway) {
      throw new JwtError("ExpiredSignatureError", "Signature has expired");
    }
  }
}

/** The issuer check: a token that names nobody is as wrong as one that names another. */
function issuerClaim(claims: JwtClaims, issuer: string | undefined): void {
  if (issuer === undefined) {
    return;
  }
  if (!("iss" in claims)) {
    throw new JwtError("MissingRequiredClaimError", 'Token is missing the "iss" claim');
  }
  if (typeof claims.iss !== "string") {
    throw new JwtError("InvalidIssuerError", "Payload Issuer (iss) must be a string");
  }
  if (claims.iss !== issuer) {
    throw new JwtError("InvalidIssuerError", "Invalid issuer");
  }
}

/**
 * The audience check.
 *
 * A token minted for another service must not be replayable here, which is
 * the whole reason the claim is verified rather than read.
 */
function audienceClaim(claims: JwtClaims, audience: string | undefined): void {
  const claimed = claims.aud;
  // What Python takes for nothing: an empty list and an empty object too.
  const absent = !claimed || (typeof claimed === "object" && Object.keys(claimed).length === 0);
  if (audience === undefined) {
    if (absent) {
      return;
    }
    throw new JwtError("InvalidAudienceError", "Invalid audience");
  }
  if (absent) {
    throw new JwtError("MissingRequiredClaimError", 'Token is missing the "aud" claim');
  }
  const claims_ = typeof claimed === "string" ? [claimed] : claimed;
  if (!Array.isArray(claims_) || claims_.some((one) => typeof one !== "string")) {
    throw new JwtError("InvalidAudienceError", "Invalid claim format in token");
  }
  if (!claims_.includes(audience)) {
    throw new JwtError("InvalidAudienceError", "Audience doesn't match");
  }
}

/** The subject and the token's own name are texts, where a token has them. */
function textClaims(claims: JwtClaims): void {
  if ("sub" in claims && typeof claims.sub !== "string") {
    throw new JwtError("InvalidSubjectError", "Subject must be a string");
  }
  if ("jti" in claims && typeof claims.jti !== "string") {
    throw new JwtError("InvalidJTIError", "JWT ID must be a string");
  }
}

/** The extensions a token may insist on. That one it may not use either: its payload stands elsewhere. */
const KNOWN_EXTENSIONS: readonly unknown[] = ["b64"];

/** Refuse a header that asks for something this server does not do. */
function checkHeader(header: JwtClaims): void {
  if ("kid" in header && typeof header.kid !== "string") {
    throw new JwtError("InvalidTokenError", "Key ID header parameter must be a string");
  }
  const { crit } = header;
  if ("crit" in header) {
    if (!Array.isArray(crit) || crit.length === 0) {
      throw new JwtError("InvalidTokenError", "Invalid 'crit' header: must be a non-empty list");
    }
    for (const extension of crit) {
      if (typeof extension !== "string") {
        throw new JwtError("InvalidTokenError", "Invalid 'crit' header: values must be strings");
      }
      if (!KNOWN_EXTENSIONS.includes(extension)) {
        throw new JwtError("InvalidTokenError", `Unsupported critical extension: ${extension}`);
      }
      if (!(extension in header)) {
        throw new JwtError("InvalidTokenError", `Critical extension '${extension}' is missing from headers`);
      }
    }
  }
  if (header.b64 === false) {
    throw new JwtError("InvalidTokenError", "A token has to hold its own payload");
  }
}

/** The parts of a token, of which nothing is known to be true. */
interface UnverifiedToken {
  header: JwtClaims;
  payload: Uint8Array;
  signature: Uint8Array;
  /** What the signature is of. */
  signed: string;
}

/**
 * Take a token apart.
 *
 * All three segments are decoded before anything is decided about them, exactly
 * as the reference's loader does. The order is observable: a token whose payload
 * is unpaddable *and* whose signature is wrong is refused for the padding, and a
 * port that verified first would say the other thing.
 */
function load(token: string): UnverifiedToken {
  const [headerSegment, payloadSegment, signatureSegment] = split(token);
  const header = jsonSegment(segment(headerSegment, "header"), "header") as JwtClaims;
  const payload = segment(payloadSegment, "payload");
  const signature = segment(signatureSegment, "crypto");
  checkHeader(header);
  return { header, payload, signature, signed: `${headerSegment}.${payloadSegment}` };
}

/**
 * The name of the key a token says it is signed with, for finding that key.
 *
 * @throws {JwtError} When it is no token at all.
 */
export function unverifiedKeyId(token: string): string | undefined {
  return load(token).header.kid as string | undefined;
}

/**
 * Verify a token and return its claims.
 *
 * The order of the checks is the reference's: the signature before any claim,
 * and among the claims the required ones, then the clock, then the issuer,
 * then the audience. A token with two things wrong therefore fails on the
 * same one in both implementations, which is what makes a refusal comparable.
 *
 * @throws {JwtError} With PyJWT's exception name as its `code`.
 */
export function decodeJwt(token: string, options: JwtDecodeOptions): JwtClaims {
  const { header, payload, signature, signed } = load(token);
  const algorithm = header.alg;
  if (algorithm === undefined) {
    throw new JwtError("InvalidAlgorithmError", "Algorithm not specified");
  }
  if (typeof algorithm !== "string" || algorithm === "" || !options.algorithms.includes(algorithm)) {
    throw new JwtError("InvalidAlgorithmError", "The specified alg value is not allowed");
  }
  if (!signatureHolds(algorithm, options.key, Buffer.from(signed), signature)) {
    throw new JwtError("InvalidSignatureError", "Signature verification failed");
  }

  const claims = jsonSegment(payload, "payload") as JwtClaims;
  requiredClaims(claims, options.require ?? []);
  timeClaims(claims, (options.now ?? (() => Date.now() / 1000))(), options.leeway ?? 0);
  issuerClaim(claims, options.issuer);
  audienceClaim(claims, options.audience);
  textClaims(claims);
  return claims;
}
