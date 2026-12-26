//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * The web interface: its pages, the cookies they set, and the frontend's files.
 *
 * Port of the Python module `provide.uterm.server.routes.pages`. The pages are
 * below `ui.app_path`, for whoever the server knows; the files are below
 * `ui.assets_path`, for anybody, and there when the server was told where they
 * are.
 */

import { extractBearerToken, nameInCookie } from "../serverauth/index.ts";
import { KEYS_PAGE } from "../sshlogin/index.ts";
import { getLogger } from "../telemetry/index.ts";
import {
  type AppServices,
  type FeatureRoute,
  malformedId,
  type RouteCall,
  refusal,
  type ServerFeature,
  settingsOf,
} from "./feature.ts";
import { frontendFile, readBuild } from "./frontend-files.ts";
import { gatewayLoginsOf } from "./gateways.ts";
import { mountPrefix, type PageKind, renderPage, surfaceOf, type UiSettings } from "./page-html.ts";
import { readableSession } from "./session-access.ts";

/** The pages, by what follows the mount. */
const PAGES: readonly (readonly [string, PageKind])[] = [
  ["/", "dashboard"],
  ["/connect", "connect"],
  ["/session/{session_id}", "session"],
  ["/operator/{session_id}", "operator"],
  ["/replay/{session_id}", "replay"],
  ["/inspect/{session_id}", "inspect"],
];

/** What may be in a cookie as it is, and what may be in one that is quoted. */
const TOKEN = /^[\w!#$%&'*+\-.^`|~:]*$/;
const NOT_QUOTABLE = /[^\w!#$%&'*+\-.^`|~: ()/<=>?@[\]{}]/gu;

/**
 * A value as Python's `http.cookies` writes it: what cannot be in a cookie is
 * its bytes, in octal. Those of a character that is not Latin-1 are UTF-8's.
 */
export function cookieValue(value: string): string {
  if (value !== "" && TOKEN.test(value)) {
    return value;
  }
  const quoted = value.replace(NOT_QUOTABLE, (one) => {
    if (one === '"' || one === "\\") {
      return `\\${one}`;
    }
    const bytes = Buffer.from(one, (one.codePointAt(0) as number) < 256 ? "latin1" : "utf8");
    return [...bytes].map((byte) => `\\${byte.toString(8).padStart(3, "0")}`).join("");
  });
  return `"${quoted}"`;
}

/** What lets the scripts and the sockets of a page act for its reader, and no script read it. */
export function pageCookies(
  app: AppServices,
  { request, principal, share }: RouteCall,
  kind: PageKind,
  sessionId: string | undefined,
): string[] {
  const auth = settingsOf<Record<"mode" | "principal_cookie" | "surface_cookie" | "token_cookie", string>>(app, "auth");
  const tunnel = settingsOf<{ cookie_secure: boolean; cookie_samesite: string }>(app, "tunnel");
  // Anybody can send this header, and decides with it only about their own cookies.
  const secure = (request.headers.get("x-forwarded-proto") ?? "").toLowerCase().includes("https");
  const cookie = (name: string, value: string, sameSite = "lax", encrypted = secure) =>
    `${name}=${cookieValue(value)}; HttpOnly; Path=/; SameSite=${sameSite}${encrypted ? "; Secure" : ""}`;
  const cookies = [
    cookie(auth.principal_cookie, nameInCookie(principal.subject_id)),
    cookie(auth.surface_cookie, surfaceOf(kind)),
  ];
  const token = extractBearerToken(request.headers);
  if (auth.mode === "jwt" && principal.subject_id !== "anonymous" && token) {
    cookies.push(cookie(auth.token_cookie, token));
  }
  if (share !== undefined && sessionId !== undefined) {
    const name = `uterm_tunnel_${sessionId}`;
    cookies.push(cookie(name, share.token, tunnel.cookie_samesite, secure && tunnel.cookie_secure));
  }
  return cookies;
}

/** A configured path as the literal part of a template. */
const literal = (path: string) => mountPrefix(path).replaceAll("{", "%7B").replaceAll("}", "%7D");

function mounted(app: AppServices): FeatureRoute[] {
  const ui = settingsOf<UiSettings>(app, "ui");
  const { title: serverTitle } = settingsOf<{ title: string }>(app, "server");
  const { frontendDir } = app;
  const logger = app.logger ?? getLogger("provide.uterm.server.ui");
  // Read once: the names in it change with a build, and a build with a restart.
  const build = frontendDir === undefined ? { vite: undefined, vanilla: undefined } : readBuild(frontendDir, logger);

  async function show(kind: PageKind, call: RouteCall): Promise<Response> {
    const sessionId = call.params.session_id;
    let title = serverTitle;
    if (sessionId !== undefined) {
      const session = malformedId(sessionId) ?? (await readableSession(app, call));
      if (session instanceof Response) {
        return session;
      }
      title = session.display_name;
    }
    const html = renderPage({ kind, title, sessionId, shareRole: call.share?.role }, ui, build);
    const page = new Response(html, { headers: { "content-type": "text/html; charset=utf-8" } });
    for (const cookie of pageCookies(app, call, kind, sessionId)) {
      page.headers.append("set-cookie", cookie);
    }
    return page;
  }

  const page = ([path, kind]: (typeof PAGES)[number]): FeatureRoute => ({
    method: "GET",
    template: literal(ui.app_path) + path,
    handle: (_app, call) => show(kind, call),
  });
  const pages = PAGES.map(page);
  if (gatewayLoginsOf(app) !== undefined) {
    pages.push(page(["/ssh-keys", "ssh-keys"]));
    const keysPage = `${mountPrefix(ui.app_path)}/ssh-keys`;
    if (keysPage !== KEYS_PAGE) {
      // Where every gateway says that the page is. Relative, so that it holds
      // behind a proxy that serves this below a path.
      const moved = { status: 307, headers: { location: `..${keysPage}` } };
      pages.push({ method: "GET", template: KEYS_PAGE, handle: async () => new Response(null, moved) });
    }
  }
  if (frontendDir === undefined) {
    return pages;
  }
  const files = (["GET", "HEAD"] as const).map(
    (method): FeatureRoute => ({
      method,
      template: `${literal(ui.assets_path)}/{*path}`,
      public: true,
      handle: async (_app, { request, params }) =>
        frontendFile(frontendDir, params.path as string, request) ?? refusal(404, "Not Found"),
    }),
  );
  return [...pages, ...files];
}

export const PAGES_AND_FILES: ServerFeature = { mounted };
