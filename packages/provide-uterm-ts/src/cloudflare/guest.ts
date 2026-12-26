//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Who comes with the cookie that a link to a session left them. */

import type { CloudflareConfig } from "./config.ts";
import { readCookie } from "./http.ts";
import { type GuestRole, guestPage } from "./invitations.ts";
import { sessionAuthContext, shareCookieName, shareRoleForRequest } from "./session-auth.ts";
import { SessionEntry } from "./session-entry.ts";
import { type WorkerEnv, wallNow } from "./workerd.ts";

/** Somebody who holds a link to a session. */
export interface Guest {
  role: GuestRole;
  /** The page that the link is for. */
  page: string;
}

/** The guest of this very session, if it is one. The registry is only read for one who shows a cookie. */
export async function guestOf(
  request: Request,
  env: WorkerEnv,
  config: CloudflareConfig,
  sessionId: string,
): Promise<Guest | undefined> {
  if (readCookie(request.headers.get("Cookie"), shareCookieName(sessionId)) === undefined) {
    return undefined;
  }
  const entry = new SessionEntry(env.SESSION_REGISTRY);
  await entry.refresh(sessionId);
  const allowed = shareRoleForRequest(request, sessionAuthContext(sessionId, config, entry), wallNow());
  if (allowed === undefined) {
    return undefined;
  }
  // Who may drive is as good as an admin to the session, and no more than an operator to a page.
  const role = allowed === "viewer" ? allowed : "operator";
  return { role, page: guestPage(role, entry.meta) };
}
