//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a browser comes back with, and whom that is good for.
 *
 * A token says itself whom it was given to, as a digest: so nothing more has to
 * be put away for it. It is looked up whole, so nobody can have it say another.
 */

import { createHash } from "node:crypto";
import type { Visitor } from "./session-auth.ts";
import { randomId } from "./session-state.ts";

/** How many random bytes a resume token is made of. */
const RESUME_TOKEN_BYTES = 32;

/** Whom a token is for: a person, by issuer, tenant and name, or whoever has a link and did not sign in. */
function markOf(random: string, visitor: string | undefined): string {
  const { principal, link }: Visitor = JSON.parse(visitor ?? "{}");
  const whom = principal ? [principal.issuer, principal.tenantId, principal.subjectId] : [link?.digest];
  return createHash("sha256")
    .update(JSON.stringify([random, ...whom]))
    .digest("base64url");
}

/** A token for whoever opened a terminal, as it is written down on their socket. */
export function resumeTokenFor(visitor: string | undefined): string {
  const random = randomId(RESUME_TOKEN_BYTES);
  return `${random}.${markOf(random, visitor)}`;
}

/** Whether a token was given to whoever opened a terminal now. */
export function isResumeTokenOf(token: string, visitor: string | undefined): boolean {
  const random = token.slice(0, token.indexOf("."));
  return token === `${random}.${markOf(random, visitor)}`;
}
