//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The keys a token's signature is checked with, and the checking.
 *
 * Port of what PyJWT's `algorithms.py` and `api_jwk.py` do for the reference. A
 * key is of one kind, and an algorithm takes one kind: which goes with which is
 * never read from the token alone.
 */

import {
  constants,
  createHmac,
  createPublicKey,
  type JsonWebKeyInput,
  type KeyObject,
  timingSafeEqual,
  verify,
} from "node:crypto";
import { JwtError } from "./jwt-error.ts";
import { isPublicKeyText } from "./public-key.ts";

/** An algorithm that is checked with a public key. */
type PublicAlgorithm =
  | { kind: "RSA" | "PSS"; hash: string }
  /** `curve` as Node names it. */
  | { kind: "EC"; hash: string; curve: string }
  | { kind: "EdDSA" };

/** What an algorithm does, and with which key. */
type Algorithm = { kind: "HMAC"; hash: string } | PublicAlgorithm;

const ES512: Algorithm = { kind: "EC", hash: "sha512", curve: "secp521r1" };

/** Every algorithm PyJWT verifies, by the name a token has for it. */
const ALGORITHMS: ReadonlyMap<string, Algorithm> = new Map<string, Algorithm>([
  ["HS256", { kind: "HMAC", hash: "sha256" }],
  ["HS384", { kind: "HMAC", hash: "sha384" }],
  ["HS512", { kind: "HMAC", hash: "sha512" }],
  ["RS256", { kind: "RSA", hash: "sha256" }],
  ["RS384", { kind: "RSA", hash: "sha384" }],
  ["RS512", { kind: "RSA", hash: "sha512" }],
  ["PS256", { kind: "PSS", hash: "sha256" }],
  ["PS384", { kind: "PSS", hash: "sha384" }],
  ["PS512", { kind: "PSS", hash: "sha512" }],
  ["ES256", { kind: "EC", hash: "sha256", curve: "prime256v1" }],
  ["ES256K", { kind: "EC", hash: "sha256", curve: "secp256k1" }],
  ["ES384", { kind: "EC", hash: "sha384", curve: "secp384r1" }],
  ["ES512", ES512],
  // The name PyJWT had for it by mistake, and still knows.
  ["ES521", ES512],
  ["EdDSA", { kind: "EdDSA" }],
]);

/** What is said of a text that holds no key an algorithm takes. */
const NO_PUBLIC_KEY = "Could not parse the provided public key.";

/** A key out of a key set. */
export interface PublishedKey {
  /** The name tokens call it by; empty for one that is not there to sign tokens. */
  id: string;
  /** The bytes of a shared secret, or a public key. */
  material: KeyObject | Buffer;
}

/** Refuse a key that is not of the kind an algorithm takes. */
function refuse(message: string): never {
  throw new JwtError("InvalidKeyError", message);
}

/** Whether a public key is the kind of key `algorithm` takes. */
function fits(key: KeyObject, algorithm: PublicAlgorithm): boolean {
  const { asymmetricKeyType: type, asymmetricKeyDetails: { namedCurve } = {} } = key;
  switch (algorithm.kind) {
    case "RSA":
    case "PSS":
      return type === "rsa";
    case "EC":
      return namedCurve === algorithm.curve;
    case "EdDSA":
      return type === "ed25519" || type === "ed448";
  }
}

const PEM_BLOCK = /-----BEGIN ([A-Z ]+)-----[^-]+-----END \1-----/g;
const PUBLIC_LABELS = new Set(["PUBLIC KEY", "RSA PUBLIC KEY"]);
const PRIVATE_LABELS = new Set(["PRIVATE KEY", "EC PRIVATE KEY"]);

/**
 * The key a PEM holds: a public one, or else the public half of a private one.
 *
 * A certificate is none. What it says about its key is for somebody to check
 * who knows who may sign it.
 */
function keyFromPem(text: string): KeyObject | undefined {
  const blocks = [...text.matchAll(PEM_BLOCK)].map(([block, label]) => ({ block, label: label as string }));
  const found = blocks.find(({ label }) => PUBLIC_LABELS.has(label));
  // With neither there is nothing to take apart, which is an error, and no key to the caller.
  const { block } = found ?? (blocks.find(({ label }) => PRIVATE_LABELS.has(label)) as { block: string });
  const key = createPublicKey(block);
  // The reference verifies nothing with a private RSA key.
  return found === undefined && key.asymmetricKeyType === "rsa" ? undefined : key;
}

/** OpenSSH's names for its curves. */
const SSH_CURVES: Readonly<Record<string, string>> = { nistp256: "P-256", nistp384: "P-384", nistp521: "P-521" };

/** The fields of an OpenSSH public key: each its length in four bytes, then that many. */
function sshFields(data: Buffer): Buffer[] {
  const fields: Buffer[] = [];
  let at = 0;
  while (at < data.length) {
    const end = at + 4 + data.readUInt32BE(at);
    if (end > data.length) {
      refuse(NO_PUBLIC_KEY);
    }
    fields.push(data.subarray(at + 4, end));
    at = end;
  }
  return fields;
}

/** The key an OpenSSH public key line holds, by its fields. The line begins with a name and a blank. */
function keyFromSsh(text: string): KeyObject | undefined {
  const [, name, body] = /(\S+)[ \t]+(\S*)/.exec(text) as unknown as [string, string, string];
  // A field that is missing is an error where it is used, and no key to the caller.
  const [kind, ...fields] = sshFields(Buffer.from(body, "base64")) as [Buffer, Buffer, Buffer];
  if (kind.toString("latin1") !== name) {
    return undefined;
  }
  const url = (bytes: Buffer) => bytes.toString("base64url");
  if (name === "ssh-rsa") {
    const [e, n] = fields;
    return keyFromJwk({ kty: "RSA", e: url(e), n: url(n) });
  }
  if (name === "ssh-ed25519") {
    return keyFromJwk({ kty: "OKP", crv: "Ed25519", x: url(fields[0]) });
  }
  const [curve, point] = fields;
  const crv = SSH_CURVES[String(curve)] as string;
  // Uncompressed, which is the only way OpenSSH writes one.
  if (point[0] !== 4 || name !== `ecdsa-sha2-${curve}`) {
    return undefined;
  }
  const half = (point.length - 1) / 2;
  return keyFromJwk({ kty: "EC", crv, x: url(point.subarray(1, 1 + half)), y: url(point.subarray(1 + half)) });
}

/** A public key out of its JSON form. */
function keyFromJwk(jwk: JsonWebKeyInput["key"]): KeyObject {
  return createPublicKey({ key: jwk, format: "jwk" });
}

/** The key a configured text holds, if any. */
function publicKeyFrom(text: string): KeyObject | undefined {
  try {
    return /^(?:ssh-(?:rsa|ed25519)|ecdsa-sha2-nistp\d+)[ \t]/.test(text) ? keyFromSsh(text) : keyFromPem(text);
  } catch {
    // Whatever is wrong with it, it is none.
  }
  return undefined;
}

/** Whether `text` is the JSON of a key, or of something that holds one. Its bytes are no secret then. */
function holdsJwk(text: string): boolean {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    // Then it holds nothing.
  }
  const rest = [parsed];
  while (rest.length > 0) {
    const one = rest.pop();
    if (typeof one === "object" && one !== null) {
      if (!Array.isArray(one) && Object.hasOwn(one, "kty")) {
        return true;
      }
      rest.push(...Object.values(one));
    }
  }
  return false;
}

/** The secret a configured text is. */
function secretFrom(text: string): Buffer {
  if (text === "") {
    refuse("HMAC key must not be empty.");
  }
  if (isPublicKeyText(text)) {
    refuse("The specified key is an asymmetric key or x509 certificate and should not be used as an HMAC secret.");
  }
  if (holdsJwk(text)) {
    refuse("The specified key looks like a JWK and should not be used directly as an HMAC secret.");
  }
  return Buffer.from(text);
}

/**
 * Whether `signature` is what `key` makes of `data` with an algorithm.
 *
 * @param name The algorithm the token names, which the caller has allowed.
 * @param key The text of a key or a shared secret, or a key out of a key set.
 * @throws {JwtError} When there is no such algorithm, or it does not take such a key.
 */
export function signatureHolds(
  name: string,
  key: string | PublishedKey,
  data: Uint8Array,
  signature: Uint8Array,
): boolean {
  const algorithm = ALGORITHMS.get(name);
  if (algorithm === undefined) {
    throw new JwtError("InvalidAlgorithmError", "Algorithm not supported");
  }
  if (algorithm.kind === "HMAC") {
    const secret = typeof key === "string" ? secretFrom(key) : key.material;
    if (!Buffer.isBuffer(secret)) {
      refuse("The specified key is an asymmetric key or x509 certificate and should not be used as an HMAC secret.");
    }
    const expected = createHmac(algorithm.hash, secret).update(data).digest();
    return signature.length === expected.length && timingSafeEqual(signature, expected);
  }
  const publicKey = typeof key === "string" ? publicKeyFrom(key) : key.material;
  if (publicKey === undefined || Buffer.isBuffer(publicKey) || !fits(publicKey, algorithm)) {
    refuse(NO_PUBLIC_KEY);
  }
  switch (algorithm.kind) {
    case "RSA":
      return verify(algorithm.hash, data, publicKey, signature);
    case "PSS": {
      const { RSA_PKCS1_PSS_PADDING: padding, RSA_PSS_SALTLEN_DIGEST: saltLength } = constants;
      return verify(algorithm.hash, data, { key: publicKey, padding, saltLength }, signature);
    }
    case "EC":
      // Two halves as long as the curve's numbers, or it is none.
      return verify(algorithm.hash, data, { key: publicKey, dsaEncoding: "ieee-p1363" }, signature);
    case "EdDSA":
      return verify(null, data, publicKey, signature);
  }
}

/** What type of key an algorithm takes, as a key set names it. */
const TYPES = { HMAC: "oct", RSA: "RSA", PSS: "RSA", EC: "EC", EdDSA: "OKP" } as const;

/** The curves of a key that need not name its algorithm. */
const OWN_CURVE = new Map<unknown, unknown[]>([
  ["EC", [undefined, "P-256", "P-384", "P-521", "secp256k1"]],
  ["OKP", ["Ed25519"]],
]);

/** How many bytes a coordinate has on each curve. */
const COORDINATES: Readonly<Record<string, number>> = { "P-256": 32, "P-384": 48, "P-521": 66, secp256k1: 32 };

const bytesIn = (value: unknown): Buffer => Buffer.from(typeof value === "string" ? value : "", "base64url");

/** Whether a member of a key set says what it is for in a way that goes with what it is. */
function isConsistent({ kty, crv, alg }: Record<string, unknown>): boolean {
  if (alg === undefined || alg === null || alg === "") {
    return kty === "RSA" || kty === "oct" || OWN_CURVE.get(kty)?.includes(crv) === true;
  }
  const algorithm = ALGORITHMS.get(alg as string);
  return algorithm !== undefined && TYPES[algorithm.kind] === kty;
}

/**
 * One member of a key set, or nothing when it is no key that can be used.
 *
 * It verifies every algorithm that takes its kind of key, whichever it names: the
 * algorithms that are allowed are for the configuration to say. A shared secret
 * that spells a public key verifies none, as whoever read that could sign.
 */
export function publishedKey(jwk: unknown): PublishedKey | undefined {
  // Of what is no object nothing can be read, as of an empty one.
  const member = (jwk ?? {}) as Record<string, unknown>;
  const { kty, crv, kid, use, k, x, y, d } = member;
  if (!isConsistent(member)) {
    return undefined;
  }
  const id = typeof kid === "string" && (use === undefined || use === null || use === "sig") ? kid : "";
  if (kty === "oct") {
    const material = bytesIn(k);
    return material.length === 0 || isPublicKeyText(material.toString("latin1")) ? undefined : { id, material };
  }
  if (kty === "EC" && [x, y].some((half) => bytesIn(half).length !== COORDINATES[String(crv)])) {
    return undefined;
  }
  // The reference verifies nothing with a private RSA key.
  if (kty === "RSA" && d !== undefined) {
    return undefined;
  }
  try {
    const material = keyFromJwk(member);
    return material.asymmetricKeyType === "x25519" || material.asymmetricKeyType === "x448"
      ? undefined
      : { id, material };
  } catch {
    // It says one thing and holds another.
  }
  return undefined;
}
