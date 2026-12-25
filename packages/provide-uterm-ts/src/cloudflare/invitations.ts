//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The invitations in a tunnel's links.
 *
 * The registry has the digest of each, and the token that it is exchanged for.
 */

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
  typeof shown === "string" && typeof digest === "string" && shown !== "" && verifyToken(shown, digest);

/** Whether an entry has such an invitation, be it used or late. Only the session's object says that it is not. */
export const hasInvitation = (entry: Record<string, unknown>, invite: string): boolean =>
  INVITATIONS.some(({ kind }) => isFor(invite, entry[`${kind}_invite_hash`]));

/** The page that a guest is sent to. */
export const guestPage = (role: GuestRole, entry: { share_page?: unknown } | undefined): string =>
  role === "operator" ? role : String(entry?.share_page || "session");
