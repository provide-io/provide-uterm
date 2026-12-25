//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The pages, and the links that let a guest in to one.
 *
 * Port of `provide.uterm.cloudflare.entry.spa` and `.share_tokens`.
 *
 * A page is a shell that loads the application and says what it is about. What
 * there is to see comes over the routes that ask who is calling.
 */

import { type ApplicationFiles, applicationFiles, refuseWriting } from "./assets.ts";
import type { CloudflareConfig } from "./config.ts";
import { type Guest, guestOf } from "./guest.ts";
import { jsonResponse } from "./http.ts";
import { hasInvitation } from "./invitations.ts";
import { requirePrincipal } from "./principal.ts";
import { readKvSession } from "./registry.ts";
import { shareCookieName } from "./session-auth.ts";
import { isAShell } from "./session-id.ts";
import { tellSession } from "./session-stub.ts";
import type { SpaRoute } from "./worker-routes.ts";
import type { WorkerEnv } from "./workerd.ts";

const TITLE = "Provide Terminal";
const APP_PATH = "/app";
const ASSETS_PATH = "/assets";

/** What a page loads from elsewhere, with what each has to be for the browser to take it. */
const XTERM_CDN = "https://cdn.jsdelivr.net/npm/@xterm/xterm@6.0.0";
const FIT_ADDON_CDN = "https://cdn.jsdelivr.net/npm/@xterm/addon-fit@0.11.0";
const FONTS_CDN = "https://fonts.googleapis.com/css2?family=Fira+Code:wght@400;700&display=swap";
const XTERM_CSS_INTEGRITY = "sha384-n2n7twoohnW+d3myBKaUgl7DSiwidw6MkQy9oesGzkPpMjejKRR3XlnD+5yCdtBD"; // pragma: allowlist secret
const XTERM_JS_INTEGRITY = "sha384-f/1U6Z9wM4D71a5eRXEZnyOTMOvjqxr2XLwh+Go1OvIl3L3tOcvUrzudnhbECwl4"; // pragma: allowlist secret
const FIT_ADDON_INTEGRITY = "sha384-txoiwu4RR2GD3qySbaj+BbzibkLbSJRcfqGYMu6z1EqHil4A2dyBiBW5dlacG6OR"; // pragma: allowlist secret

/** What of a page, or of being sent to one, must not be kept: it is one person's. */
const NOT_KEPT = { "Cache-Control": "no-store" };

const style = (url: string, more = ""): string => `<link rel='stylesheet' href='${url}'${more}>`;
const script = (url: string, more: string): string => `<script src='${url}'${more}></script>`;
const known = (integrity: string): string => ` integrity='${integrity}' crossorigin='anonymous'`;

/** A page that loads the application, which is told what it is about. */
export function pageHtml({ script: application, styles }: ApplicationFiles, about: Record<string, unknown>): string {
  // Every "<", as "<!--<script>" would keep the element from ending where it does.
  const bootstrap = JSON.stringify(about).replaceAll("<", "\\u003c");
  return [
    "<!DOCTYPE html><html lang='en'><head><meta charset='UTF-8'>",
    "<meta name='viewport' content='width=device-width, initial-scale=1.0'>",
    `<title>${TITLE}</title>`,
    ...styles.map((file) => style(`${ASSETS_PATH}/${file}`)),
    style(`${XTERM_CDN}/css/xterm.css`, known(XTERM_CSS_INTEGRITY)),
    style(FONTS_CDN),
    script(`${XTERM_CDN}/lib/xterm.js`, known(XTERM_JS_INTEGRITY)),
    script(`${FIT_ADDON_CDN}/lib/addon-fit.js`, known(FIT_ADDON_INTEGRITY)),
    "</head><body><div id='app-root'></div>",
    "<noscript><div class='page'><div class='card'>This application requires JavaScript.</div></div></noscript>",
    `<script type='application/json' id='app-bootstrap'>${bootstrap}</script>`,
    `<script type='module' src='${ASSETS_PATH}/${application}'></script>`,
    "</body></html>",
  ].join("");
}

/** Serve the page of a route to whoever signed in, or holds a link to its session. */
export async function servePage(
  request: Request,
  env: WorkerEnv,
  config: CloudflareConfig,
  { kind, sessionId, surface }: SpaRoute,
): Promise<Response> {
  const refusal = refuseWriting(request);
  if (refusal !== undefined) {
    return refusal;
  }
  const guest = sessionId === undefined ? undefined : await guestOf(request, env, config, sessionId);
  if (kind === "share") {
    return await followLink(request, env, sessionId as string, guest);
  }
  const { refusal: stranger } = guest === undefined ? await requirePrincipal(request, config.jwt) : {};
  if (stranger !== undefined) {
    return stranger;
  }
  const files = await applicationFiles(request, env);
  if (files === undefined) {
    return jsonResponse({ error: "frontend_unavailable" }, 503);
  }
  const page = pageHtml(files, {
    page_kind: kind,
    title: TITLE,
    app_path: APP_PATH,
    assets_path: ASSETS_PATH,
    session_id: sessionId,
    surface,
    ...(guest && { surface: guest.role === "operator" ? "operator" : "user", share_role: guest.role }),
  });
  return new Response(page, { headers: { "Content-Type": "text/html; charset=utf-8", ...NOT_KEPT } });
}

const sendTo = (page: string, sessionId: string, headers: Record<string, string> = {}): Response =>
  new Response(null, {
    status: 302,
    headers: { Location: `${APP_PATH}/${page}/${sessionId}`, ...NOT_KEPT, ...headers },
  });

/** Let somebody in who follows a link, and send them where nothing is left of it in the address. */
async function followLink(
  request: Request,
  env: WorkerEnv,
  sessionId: string,
  guest: Guest | undefined,
): Promise<Response> {
  const { protocol, searchParams } = new URL(request.url);
  const invite = searchParams.get("invite");
  if (invite && request.method === "GET" && !isAShell(sessionId)) {
    const entry = await readKvSession(env.SESSION_REGISTRY, sessionId).catch(() => null);
    if (entry === null) {
      return jsonResponse({ error: "registry_unavailable" }, 503);
    }
    // One that was made up starts no object.
    const redeemed =
      entry && hasInvitation(entry, invite)
        ? await tellSession(env, request.url, sessionId, "redeem", { invite })
        : undefined;
    if (redeemed?.ok) {
      const { page, token } = (await redeemed.json()) as { page: string; token: string };
      const secure = protocol === "https:" ? "; Secure" : "";
      return sendTo(page, sessionId, {
        "Set-Cookie": `${shareCookieName(sessionId)}=${token}; Path=/; HttpOnly; SameSite=Lax${secure}`,
      });
    }
  }
  return guest === undefined
    ? jsonResponse({ error: "not_found", session_id: sessionId }, 404)
    : sendTo(guest.page, sessionId);
}
