//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The fingerprint of an SSH public key.
 *
 * Port of the Python module `provide.uterm.auth`. It has to be the string that
 * `ssh-keygen -lf` prints. Fingerprint a different set of bytes and a key is not
 * found again; collide two and they become one key.
 */

import { createHash } from "node:crypto";

/** Key-type prefixes that mark the OpenSSH text form. */
const KEY_TYPE_PREFIXES = ["ssh-", "ecdsa-", "sk-ssh-", "sk-ecdsa-"];

/** The prefix `ssh-keygen -lf` prints. */
const FINGERPRINT_PREFIX = "SHA256:";

/** Base64 alphabet, for the strict decode the reference performs. */
const BASE64 = /^[A-Za-z0-9+/]*={0,2}$/;

/** Decode base64, refusing anything the strict decoder would. */
function decodeBase64(text: string): Uint8Array {
  if (!BASE64.test(text) || text.length % 4 !== 0) {
    throw new Error("invalid base64 in public key: Only base64 data is allowed");
  }
  return Uint8Array.from(Buffer.from(text, "base64"));
}

/**
 * The wire-format bytes inside `blob`.
 *
 * Accepts the OpenSSH text form or the raw wire format. A prefix it does not
 * recognise is treated as raw bytes — which is why the prefix list has to
 * match the reference's, or the *text* gets fingerprinted instead of the key.
 */
function coerceToBinaryPubkey(blob: Uint8Array): Uint8Array {
  const text = Buffer.from(blob).toString("latin1").trim();
  if (KEY_TYPE_PREFIXES.some((prefix) => text.startsWith(prefix))) {
    // Only the first token after the key type is the payload; anything after
    // it is a comment, even when it looks like more base64.
    const parts = text.split(/\s+/, 2);
    if (parts.length < 2 || parts[1] === undefined || parts[1] === "") {
      throw new Error("malformed OpenSSH public key line");
    }
    return decodeBase64(parts[1]);
  }
  // As it is: a key may begin or end with a byte that is white space in text.
  return blob;
}

/**
 * The OpenSSH-style SHA-256 fingerprint of a public key.
 *
 * Base64 of the digest with the padding stripped, which is what
 * `ssh-keygen -lf` prints — padded base64, or hex, would be a fingerprint
 * nobody can paste from their own key.
 *
 * @throws {Error} If the blob cannot be read as a public key.
 */
export function fingerprintFromOpensshBlob(blob: Uint8Array | string): string {
  const bytes = typeof blob === "string" ? Uint8Array.from(Buffer.from(blob, "utf8")) : blob;
  const binary = coerceToBinaryPubkey(bytes);
  const digest = createHash("sha256").update(binary).digest("base64");
  return `${FINGERPRINT_PREFIX}${digest.replace(/=+$/, "")}`;
}
