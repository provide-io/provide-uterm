//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What must never be taken for a shared secret.
 *
 * Port of `is_public_key_text` in `provide.uterm.server.auth`.
 */

import { PY_SPACE_CLASS } from "../pycompat/index.ts";

/** The algorithms whose key is a shared secret. */
export const HMAC_ALGORITHMS: ReadonlySet<string> = new Set(["HS256", "HS384", "HS512"]);

/** A PEM or SSH2 header anywhere, or an OpenSSH public key. */
const PUBLIC_KEY_TEXT = new RegExp(
  `----[- ]BEGIN |^${PY_SPACE_CLASS}*(?:ssh-(?:rsa|dss|ed25519)|ecdsa-sha2-nistp\\p{Nd}+|` +
    `sk-(?:ssh|ecdsa)-[^${PY_SPACE_CLASS.slice(1)}+)${PY_SPACE_CLASS}`,
  "u",
);

/**
 * Whether `text` is, or holds, a key anybody may know.
 *
 * Used as an HMAC secret it would let anybody sign.
 */
export function isPublicKeyText(text: string): boolean {
  return PUBLIC_KEY_TEXT.test(text);
}
