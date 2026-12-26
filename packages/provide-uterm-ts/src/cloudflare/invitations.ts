//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The invitations in a tunnel's links.
 *
 * Port of `provide.uterm.cloudflare._invitations`. The registry has the digest of
 * each, and the token that it is exchanged for. That is sealed with the
 * invitation, which nobody has but whom the link was given to: what the
 * registry has lets nobody in.
 */

import { createHmac } from "node:crypto";
import { verifyToken } from "../serverauth/index.ts";

/** What an invitation is for. The one to drive with comes first. */
export const INVITATIONS = [
  { role: "operator", kind: "control" },
  { role: "viewer", kind: "share" },
] as const;

/** What the pages call somebody who holds a link. */
export type GuestRole = (typeof INVITATIONS)[number]["role"];

/** Whether what somebody shows is what a field has the digest of. */
export const isFor = (shown: unknown, digest: unknown): boolean =>
  typeof shown === "string" && typeof digest === "string" && verifyToken(shown, digest);

/** Whether an entry has such an invitation, be it used or late. Only the session's object says that it is not. */
export const hasInvitation = (entry: Record<string, unknown>, invite: string): boolean =>
  INVITATIONS.some(({ kind }) => isFor(invite, entry[`${kind}_invite_hash`]));

/** What the pad of an invitation is made for. */
const PURPOSE = "provide-uterm tunnel invitation";

/** The longest text that a pad covers, in bytes, which is a digest's length. */
const PAD_BYTES = 64;

/**
 * A text, or what was made of it before, under the pad of an invitation.
 *
 * An invitation is random and seals one token, so its pad is used once.
 */
function withPad(text: Uint8Array, invitation: string): Buffer {
  const pad = createHmac("sha512", invitation).update(PURPOSE).digest();
  return Buffer.from(text.subarray(0, PAD_BYTES).map((byte, at) => byte ^ (pad[at] as number)));
}

/** A token as only the invitation opens it. @throws RangeError For one that the pad would not cover. */
export function seal(token: string, invitation: string): string {
  const text = Buffer.from(token);
  if (text.length > PAD_BYTES) {
    throw new RangeError("the token is too long to be sealed");
  }
  return withPad(text, invitation).toString("base64").replaceAll("+", "-").replaceAll("/", "_");
}

/** What was sealed with the invitation. Of anything else it is no token; its digest tells. */
export function unseal(sealed: unknown, invitation: string): string {
  return typeof sealed === "string" ? withPad(Buffer.from(sealed, "base64url"), invitation).toString() : "";
}

/** The page that a guest is sent to. */
export const guestPage = (role: GuestRole, entry: { share_page?: unknown } | undefined): string =>
  role === "operator" ? role : String(entry?.share_page || "session");
