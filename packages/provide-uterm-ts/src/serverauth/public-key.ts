//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What must never be taken for a shared secret.
 *
 * Port of `provide.uterm.server.public_key_text`.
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

const BASE64 = /^([A-Za-z0-9+/_-]+)=*$/;
const SPACE = new RegExp(PY_SPACE_CLASS, "gu");

const [INTEGER, BIT_STRING, OID, SEQUENCE] = [0x02, 0x03, 0x06, 0x30];

/** What `text` spells in either base64 alphabet, padded or not; empty if nothing. */
function fromBase64(text: string): Buffer {
  const digits = BASE64.exec(text.replace(SPACE, ""))?.[1];
  return digits === undefined || digits.length % 4 === 1 ? Buffer.alloc(0) : Buffer.from(digits, "base64");
}

/** The DER elements `data` consists of, by tag and content; empty unless they fill it. */
function elements(data: Buffer): { tag: number; content: Buffer }[] {
  const found: { tag: number; content: Buffer }[] = [];
  let at = 0;
  while (at < data.length) {
    let size = data[at + 1] ?? 0;
    let start = at + 2;
    if (size >= 0x80) {
      const digits = data.subarray(start, start + size - 0x80);
      start += size - 0x80;
      size = digits.reduce((total, byte) => total * 256 + byte, 0);
    }
    const end = start + size;
    if (end > data.length) {
      return [];
    }
    found.push({ tag: data[at] as number, content: data.subarray(start, end) });
    at = end;
  }
  return found;
}

/** Whether `data` is a SubjectPublicKeyInfo, a PKCS#1 public key or a certificate. */
function isPublicDer(data: Buffer): boolean {
  const [outer, ...rest] = elements(data);
  if (outer?.tag !== SEQUENCE || rest.length > 0) {
    return false;
  }
  const parts = elements(outer.content);
  const tags = parts.map(({ tag }) => tag).join();
  if (tags === `${INTEGER},${INTEGER}`) {
    return true;
  }
  if (tags !== `${SEQUENCE},${BIT_STRING}` && tags !== `${SEQUENCE},${SEQUENCE},${BIT_STRING}`) {
    return false;
  }
  // The algorithm stands before the bits, and starts with its name.
  const algorithm = parts.at(-2) as { content: Buffer };
  return elements(algorithm.content)[0]?.tag === OID;
}

/**
 * Whether `text` is, or holds, a key anybody may know.
 *
 * Used as an HMAC secret it would let anybody sign. A key without the header
 * lines of its PEM is told from a secret in base64 by what it spells.
 */
export function isPublicKeyText(text: string): boolean {
  return PUBLIC_KEY_TEXT.test(text) || isPublicDer(fromBase64(text));
}
