//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * At-rest storage for tunnel bearer tokens.
 *
 * Port of `provide.uterm.tunnel.token_hash`.
 *
 * The hub holds tunnel tokens in memory. A disclosure — a core dump, a
 * debugger, a log of object state — would otherwise leak every active share
 * and control token verbatim; hashing before storage means it leaks only
 * digests, and the originals cannot be reconstructed without brute-forcing a
 * 256-bit preimage.
 *
 * The digest is BLAKE2b-256, which the host runtime cannot produce: it offers
 * only the 64-byte variant, and the length is part of the hash rather than a
 * truncation of it. See `pycompat/blake2b`.
 */

import { blake2b } from "../pycompat/index.ts";
import { digestsMatch } from "./digests.ts";

/** Matching the entropy of the 32-byte tokens the tunnel routes issue. */
const DIGEST_BYTES = 32;

/**
 * The digest of a token.
 *
 * An empty token hashes to the empty string rather than to the digest of
 * nothing, so that "no token configured" reads the same as "no match" — a
 * digest of the empty string would authenticate a caller who sent nothing.
 */
export function hashToken(plain: string): string {
  if (plain === "") {
    return "";
  }
  return Buffer.from(blake2b(Buffer.from(plain), DIGEST_BYTES)).toString("hex");
}

/**
 * Whether a token matches a stored digest.
 *
 * Constant-time against the digest, which is what stops an attacker learning
 * a stored hash a byte at a time. An empty slot authenticates nobody: an empty
 * token hashes to what an empty slot holds, so it is refused first, and no
 * other token has a digest as short as that.
 */
export function verifyToken(plain: string, storedHash: string): boolean {
  return plain !== "" && digestsMatch(hashToken(plain), storedHash);
}
