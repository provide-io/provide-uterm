//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Whether an SSH client holds the key that it offers. */

import { createHash, createPublicKey, type KeyObject, verify } from "node:crypto";
import type { AuthContext, PublicKeyAuthContext } from "ssh2";
import ssh2 from "ssh2";
import { wireStrings } from "../sshlogin/index.ts";

/** What a request to log in with a key is made of. */
export type KeyProof = Pick<PublicKeyAuthContext, "key" | "signature" | "blob" | "hashAlgo">;

/** The type of the keys that sign with SHA-1 if nothing else is said, which is refused. */
const RSA = "ssh-rsa";
/** One byte of what the person did, and a counter of four, behind the signature of a key in hardware. */
const HARDWARE_TAIL_BYTES = 5;
/** Set in the first of them when somebody touched the key. */
const TOUCHED = 0x01;
const P256_NUMBER_BYTES = 32;

const sha256 = (data: Uint8Array) => createHash("sha256").update(data).digest();

// What is cut short, missing or too long throws in these, and proves nothing.

/** The numbers of an ECDSA signature, one after the other as `verify` takes the two there should be. */
function numbersOf(signature: Buffer): Buffer {
  const numbers = (wireStrings(signature) as Buffer[]).map((part) =>
    // A zero says that it is not negative.
    Buffer.from(part.toString("hex").replace(/^00/, ""), "hex"),
  );
  return Buffer.concat(numbers.flatMap((number) => [Buffer.alloc(P256_NUMBER_BYTES - number.length), number]));
}

/** The public key that a key in hardware has, and the application it is for. */
function hardwareKeyOf(data: Buffer): { key: KeyObject; application: Buffer } {
  const parts = wireStrings(data) as Buffer[];
  // Ed25519 has the key alone before the application, ECDSA the curve and the point.
  const [point, application] = parts.slice(-2) as [Buffer, Buffer];
  const coordinate = (from: number) => point.subarray(from, from + P256_NUMBER_BYTES).toString("base64url");
  const jwk =
    parts.length === 3
      ? { kty: "OKP", crv: "Ed25519", x: coordinate(0) }
      : { kty: "EC", crv: "P-256", x: coordinate(1), y: coordinate(1 + P256_NUMBER_BYTES) };
  return { key: createPublicKey({ key: jwk, format: "jwk" }), application };
}

/** Whether a key in hardware made `signature` over `blob`, and somebody touched it for that. */
function isSignedByHardware(data: Buffer, signature: Buffer, blob: Buffer): boolean {
  const found = hardwareKeyOf(data);
  const tail = signature.subarray(-HARDWARE_TAIL_BYTES);
  const made = signature.subarray(0, -HARDWARE_TAIL_BYTES);
  if ((tail.readUInt8(0) & TOUCHED) === 0) {
    return false;
  }
  const signed = Buffer.concat([sha256(found.application), tail, sha256(blob)]);
  if (found.key.asymmetricKeyType === "ed25519") {
    return verify(null, signed, found.key, made);
  }
  return verify("sha256", signed, { key: found.key, dsaEncoding: "ieee-p1363" }, numbersOf(made));
}

/** Whether `proof` asks to sign, or signs, with SHA-1. */
export function usesSha1({ key, hashAlgo }: Pick<KeyProof, "key" | "hashAlgo">): boolean {
  return key.algo === RSA && hashAlgo === undefined;
}

/**
 * Accept a request to log in. One with a key and no signature is thereby asked to sign.
 *
 * An RSA key signs with the algorithm that its holder names, and the answer has
 * to name the same (RFC 4252 section 7). The library would say "ssh-rsa" for all
 * of them, at which OpenSSH hangs up.
 */
export function accept(context: AuthContext): void {
  if (context.method === "publickey" && context.key.algo === RSA && context.hashAlgo !== undefined) {
    context.key = { ...context.key, algo: context.hashAlgo.replace("sha", "rsa-sha2-") };
  }
  context.accept();
}

/**
 * Whether the request carries a signature that the offered key made.
 *
 * A client may ask "would you accept this key?" before it signs with it (RFC
 * 4252 section 7), and anybody who has a `.pub` file can ask. So an offered key
 * is evidence of nothing. `ssh2` hands the signature over as it came, so the
 * check is made here.
 */
export function isSignedByItsKey({ key, signature, blob, hashAlgo }: KeyProof): boolean {
  try {
    // Without either of them there is nothing to verify, which throws.
    const [made, over] = [signature, blob] as [Buffer, Buffer];
    if (key.algo.startsWith("sk-")) {
      return isSignedByHardware(key.data, made, over);
    }
    const parsed = ssh2.utils.parseKey(`${key.algo} ${key.data.toString("base64")}`);
    return !(parsed instanceof Error) && parsed.verify(over, made, hashAlgo) === true;
  } catch {
    // Such as a point that is on no curve.
    return false;
  }
}
