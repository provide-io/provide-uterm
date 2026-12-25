//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Who sent a request, whatever it asks for.
 *
 * Port of `_require_authenticated` of the Python module
 * `provide.uterm.server.app.factory_impl`. The one place that turns headers
 * into a principal, for plain requests and upgrades alike.
 */

import {
  type AuthSettings,
  anonymousPrincipal,
  digestsMatch,
  extractBearerToken,
  principalFromJwtToken,
  type ServerPrincipal,
} from "../serverauth/index.ts";

/** The settings a caller is known by. */
export interface RequestAuthSettings extends AuthSettings {
  /** The cookie a browser may bring its token in, as it can set no header on an upgrade. */
  token_cookie?: string | null | undefined;
  /** What workers connect with. */
  worker_bearer_token?: string | null | undefined;
}

/** How callers are told apart. */
export interface RequestAuthOptions {
  auth: RequestAuthSettings;
  now?: (() => number) | undefined;
  /** Every upgrade is an admin's. For end-to-end tests of a browser, and nothing else. */
  testMode?: boolean | undefined;
}

type RequestHeaders = { get(name: string): string | null };

/** Where the workers connect. */
const WORKER_SOCKETS = "/ws/worker/";

function principal(subjectId: string): ServerPrincipal {
  return { ...anonymousPrincipal(), subject_id: subjectId, roles: new Set(["admin"]), scopes: new Set(["*"]) };
}

/** The value of one cookie, without the quotes it may be in. */
export function cookieValue(headers: RequestHeaders, name: string | null | undefined): string | undefined {
  if (!name) {
    return undefined;
  }
  for (const pair of (headers.get("cookie") ?? "").split(";")) {
    const equals = pair.indexOf("=");
    if (equals !== -1 && pair.slice(0, equals).trim() === name) {
      return pair
        .slice(equals + 1)
        .trim()
        .replace(/^"(.*)"$/, "$1");
    }
  }
  return undefined;
}

/** Who a request is from. The anonymous principal when nothing it carries says so. */
export function requestPrincipal(headers: RequestHeaders, options: RequestAuthOptions): ServerPrincipal {
  const { auth, now } = options;
  const token = extractBearerToken(headers) || cookieValue(headers, auth.token_cookie);
  if (!token) {
    return anonymousPrincipal();
  }
  try {
    return principalFromJwtToken(token, auth, now);
  } catch {
    return anonymousPrincipal();
  }
}

/** Who an upgrade to `path` is from. A worker brings the workers' token, which is no JWT. */
export function upgradePrincipal(headers: RequestHeaders, path: string, options: RequestAuthOptions): ServerPrincipal {
  if (options.testMode === true) {
    return principal("test-admin");
  }
  const expected = options.auth.worker_bearer_token;
  if (expected && path.startsWith(WORKER_SOCKETS) && digestsMatch(extractBearerToken(headers) ?? "", expected)) {
    return principal("worker");
  }
  return requestPrincipal(headers, options);
}
