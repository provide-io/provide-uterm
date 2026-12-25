//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What the Worker and the Durable Object answer with, and which requests they
 * take from a browser at all.
 *
 * Port of `provide.uterm.cloudflare.entry.security` and of the cross-site
 * check in `provide.uterm.cloudflare.api.http_routes._dispatch`.
 */

import { netlocOf } from "../pycompat/netloc.ts";
import { resolveSecurityHeaders } from "../serverconfig/security-headers.ts";
import type { CloudflareConfig } from "./config.ts";

/** The methods that change something. */
const STATE_CHANGING_METHODS: ReadonlySet<string> = new Set(["POST", "PUT", "PATCH", "DELETE"]);

/** An answer that is JSON. */
export function jsonResponse(data: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return Response.json(data, { status, headers });
}

/** The answer for a path that nothing serves. */
export function notFound(path: string): Response {
  return jsonResponse({ error: "not_found", path }, 404);
}

/**
 * The same answer with the deployment's security headers on it.
 *
 * On a copy: the headers of what a Durable Object answered cannot be changed.
 */
export function withSecurityHeaders(response: Response, config: CloudflareConfig): Response {
  const secured = new Response(response.body, response);
  const headers = resolveSecurityHeaders({
    mode: config.security_mode,
    csp: config.security_csp,
    hsts: config.security_hsts,
    x_frame_options: config.security_x_frame_options,
    x_content_type_options: config.security_x_content_type_options,
    referrer_policy: config.security_referrer_policy,
    permissions_policy: config.security_permissions_policy,
  });
  for (const [name, value] of headers) {
    secured.headers.set(name, value);
  }
  return secured;
}

/**
 * Read one cookie from a request's `Cookie` header.
 *
 * A request without that header holds none. What stands for the missing one
 * names no cookie either.
 */
export function readCookie(header: string | null, name: string): string | undefined {
  for (const part of String(header).split(";")) {
    const separator = part.indexOf("=");
    // One without a value has its name to its end, and would be cut short.
    if (separator !== -1 && part.slice(0, separator).trim() === name) {
      const value = part.slice(separator + 1).trim();
      if (value !== "") {
        return value;
      }
    }
  }
  return undefined;
}

/** Whether a request asks for a WebSocket. */
export function isUpgrade(headers: Headers): boolean {
  return headers.get("Upgrade")?.toLowerCase() === "websocket";
}

/** Whether a method changes something. */
export function isStateChanging(method: string): boolean {
  return STATE_CHANGING_METHODS.has(method.toUpperCase());
}

/**
 * Whether a browser sent this for a page of another site.
 *
 * The Access cookie is a credential the browser adds by itself, and its
 * `SameSite` is not this Worker's to set. A client that is no browser sends
 * neither header and is let through: it has no such cookie, and has to say who
 * it is.
 */
export function isCrossSite(request: Pick<Request, "headers" | "url">): boolean {
  const site = request.headers.get("Sec-Fetch-Site")?.toLowerCase();
  if (site) {
    return site === "cross-site";
  }
  const origin = request.headers.get("Origin");
  if (!origin) {
    return false;
  }
  return !origin.includes("://") || netlocOf(origin) !== netlocOf(request.url);
}
