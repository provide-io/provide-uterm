//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Signing helpers for governance webhook payloads.
 *
 * Port of the Python module `provide.uterm.server.webhook_signing`.
 *
 * Signed over `"{timestamp}.{body}"`, so a captured request cannot be
 * replayed once the window has passed — and verified fail-closed when there
 * is no signing secret, because an empty key HMACs to something anyone who
 * knows the body and the timestamp can forge.
 */

import { createHmac } from "node:crypto";
import { parseJson } from "../control-channel/index.ts";
import { pyFloat } from "../pycompat/index.ts";
import { digestsMatch } from "./digests.ts";

/** How far a timestamp may be from now, in either direction. */
export const WEBHOOK_MAX_AGE_S = 300.0;

/** The `sha256=<hex>` signature over `timestamp` and `body`. */
export function buildWebhookSignature(secret: string, body: Uint8Array, timestamp: string): string {
  // The separator matters: concatenating the two would let a body that
  // starts with digits masquerade as a different timestamp.
  const signed = Buffer.concat([Buffer.from(`${timestamp}.`, "utf8"), Buffer.from(body)]);
  return `sha256=${createHmac("sha256", Buffer.from(secret, "utf8")).update(signed).digest("hex")}`;
}

/**
 * The digest that a fresh, valid signature holds, or nothing.
 *
 * It names the message, where the header does not: the same digest can be
 * written with or without its prefix, in other letters, with blanks around it.
 */
export function verifiedDigest(
  secret: string | null | undefined,
  body: Uint8Array,
  signatureHeader: string | undefined,
  timestampHeader: string | undefined,
  options: { maxAgeS?: number; now?: number } = {},
): string | undefined {
  // Before anything else: a signature cannot be authenticated without a
  // shared secret, and HMAC with an empty key is forgeable by anyone. This
  // has to hold however the function is reached, including from a directly
  // constructed provider that never saw the config validator.
  if ((secret ?? "").trim() === "") {
    return undefined;
  }
  if (
    signatureHeader === undefined ||
    signatureHeader === "" ||
    timestampHeader === undefined ||
    timestampHeader === ""
  ) {
    return undefined;
  }
  const timestamp = pyFloat(timestampHeader);
  // One that is not finite names no instant. NaN compares false with
  // everything, so it would pass the window below at any age.
  if (timestamp === undefined || !Number.isFinite(timestamp)) {
    return undefined;
  }
  const now = options.now ?? Date.now() / 1000;
  const maxAge = options.maxAgeS ?? WEBHOOK_MAX_AGE_S;
  // Both directions: a clock ahead of the sender is as much of a replay
  // window as one behind.
  if (Math.abs(now - timestamp) > maxAge) {
    return undefined;
  }
  let supplied = signatureHeader.trim();
  if (supplied.toLowerCase().startsWith("sha256=")) {
    supplied = supplied.slice(supplied.indexOf("=") + 1).trim();
  }
  // Not load-bearing on its own — an empty string is a different length
  // from a digest, so the comparison refuses it either way — but a bare
  // prefix is a malformed header, not a wrong signature, and saying so here
  // does not depend on that.
  if (supplied === "") {
    return undefined;
  }
  const expected = buildWebhookSignature(secret as string, body, timestampHeader).split("=")[1] as string;
  return digestsMatch(supplied, expected) ? expected : undefined;
}

/**
 * Whether a webhook request carries a fresh, valid signature.
 *
 * @returns `false` for every failure. There is no partial success here: a
 *   request either proved it came from the holder of the secret or it did not.
 */
export function verifyWebhookSignature(...signed: Parameters<typeof verifiedDigest>): boolean {
  return verifiedDigest(...signed) !== undefined;
}

/**
 * Whether a policy webhook's answer may be believed.
 *
 * With a secret configured the answer must carry a fresh signature over its own
 * bytes, so that whoever sits between the server and its policy engine cannot
 * answer for it. Without one there is nothing to verify against.
 */
export function responseSignatureOk(
  secret: string | null | undefined,
  body: Uint8Array,
  headers: Readonly<Record<string, string | string[] | undefined>>,
  now: number,
): boolean {
  if ((secret ?? "").trim() === "") {
    return true;
  }
  const [signature, timestamp] = ["x-uterm-signature", "x-uterm-timestamp"].map((name) => headers[name]?.toString());
  return verifyWebhookSignature(secret, body, signature, timestamp, { now });
}

/**
 * Whether the body a webhook answered a decision with allows.
 *
 * Only the JSON literal `true` under `allow` does. A truthy reading would
 * admit a webhook that answered `"false"`.
 */
export function webhookAllows(body: string): boolean {
  try {
    return (parseJson(body) as { allow?: unknown } | null)?.allow === true;
  } catch {
    return false;
  }
}
