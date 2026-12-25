//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * Which pages may open a WebSocket here.
 *
 * Port of `WebSocketOriginMiddleware` of the Python module
 * `provide.uterm.server.app.middleware`. A browser sends `Origin` with every
 * upgrade and no preflight, and it sends its cookies too: unless the server
 * looks, any page a signed-in operator opens can drive their terminals.
 */

/** An origin as two are compared: no slash at its end, and no case. */
function normalized(origin: string): string {
  return origin.replace(/\/+$/, "").toLowerCase();
}

/** The gate for one server's `server.allowed_origins`. */
export class OriginGate {
  readonly #allowed: ReadonlySet<string>;

  constructor(allowedOrigins: readonly string[]) {
    this.#allowed = new Set(allowedOrigins.map(normalized));
  }

  /**
   * Whether an upgrade may go on.
   *
   * A client that names no origin is no browser. A page this server itself
   * handed out is always let through, and no other unless it is listed.
   */
  admits(headers: { get(name: string): string | null }, secure: boolean): boolean {
    const sent = headers.get("origin");
    if (sent === null || this.#allowed.has("*")) {
      return true;
    }
    const origin = normalized(sent);
    const host = headers.get("host")?.trim() ?? "";
    const own = `${secure ? "https" : "http"}://${normalized(host)}`;
    return (host !== "" && origin === own) || this.#allowed.has(origin);
  }
}
