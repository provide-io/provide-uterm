//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The tunnel link a caller holds beside their own sign-in.
 *
 * Port of `resolve_tunnel_share_principal` and `with_link` of the Python module
 * `provide.uterm.server.app.factory_tunnel_auth`. Whoever used an invite has the
 * link's token in a cookie of the session it was for, and the cookie counts on
 * the paths of that session only.
 */

import { ANONYMOUS_SUBJECT, anonymousPrincipal, type ServerPrincipal } from "../serverauth/index.ts";
import { cookiesOf } from "./cookies.ts";
import { type AppServices, type RouteCall, settingsOf } from "./feature.ts";
import type { Caller } from "./identity.ts";
import { mountPrefix } from "./page-html.ts";
import { decodedPath, SESSION_IN_PATH } from "./route-binding.ts";
import { tunnelsOf } from "./tunnels.ts";

/** What a session may be called in a path. */
const ID = SESSION_IN_PATH.source.slice(1, -1);

/** The cookie that holds the token of a link to `sessionId`. */
export const linkCookie = (sessionId: string): string => `uterm_tunnel_${sessionId}`;

/** The session whose link counts at `path`, with the pages mounted at `appPath`. */
export function sharedSession(path: string, appPath: string): string | undefined {
  const pages = `${mountPrefix(appPath)}/`;
  // What is not below them begins with a slash, and is none of them.
  const page = path.startsWith(pages) ? path.slice(pages.length) : path;
  return (
    new RegExp(`^/api/sessions/(${ID})(?:/.*)?$`, "u").exec(path)?.[1] ??
    new RegExp(`^/ws/browser/(${ID})/term$`, "u").exec(path)?.[1] ??
    new RegExp(`^/worker/(${ID})/hijack(?:/.*)?$`, "u").exec(path)?.[1] ??
    new RegExp(`^(?:session|operator|replay|inspect)/(${ID})$`, "u").exec(page)?.[1]
  );
}

/** Who a request is from. */
export type Known = Pick<RouteCall, "principal" | "share" | "gateway">;

/** Who the holder of a link to `sessionId` is at its terminal. */
export function linkHolder(sessionId: string, which: "share" | "control"): ServerPrincipal {
  const nobody = anonymousPrincipal();
  return which === "control"
    ? {
        ...nobody,
        subject_id: `share:${sessionId}:operator`,
        roles: new Set(["admin"]),
        scopes: new Set(["*"]),
        admin_session_scope: sessionId,
      }
    : { ...nobody, subject_id: `share:${sessionId}:viewer`, scopes: new Set(["session.read"]), tunnel_share: true };
}

/**
 * `own` with the `link` beside it. Somebody who did not sign in goes by the name
 * of the link and has no role of their own.
 */
export function holding(own: ServerPrincipal, link: ServerPrincipal): ServerPrincipal {
  return own.subject_id === ANONYMOUS_SUBJECT
    ? { ...own, subject_id: link.subject_id, roles: new Set(), link }
    : { ...own, link };
}

/**
 * Whoever signed in as `own`, with the link their cookie holds for the session
 * of `path`.
 */
export function withLink(
  app: AppServices,
  { headers, clientAddress }: Caller,
  path: string,
  own: ServerPrincipal,
): Known {
  const { app_path: appPath } = settingsOf<{ app_path: string }>(app, "ui");
  const sessionId = sharedSession(decodedPath(path), appPath);
  const token = sessionId && cookiesOf(headers).get(linkCookie(sessionId));
  if (!sessionId || !token) {
    return { principal: own };
  }
  const which = tunnelsOf(app).holderOf(sessionId, token, clientAddress);
  if (which !== "share" && which !== "control") {
    return { principal: own };
  }
  return {
    principal: holding(own, linkHolder(sessionId, which)),
    share: { role: which === "control" ? "operator" : "viewer", token },
  };
}
