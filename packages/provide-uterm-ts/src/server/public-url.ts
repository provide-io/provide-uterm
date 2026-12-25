//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Where a client reaches the server, for the links it hands out. */

import { SERVER_CONFIG_DEFAULTS } from "../serverconfig/index.ts";
import { type AppServices, type RouteCall, settingsOf } from "./feature.ts";

/** `[server]`, as much as links are made of. */
interface Bind {
  public_base_url: string;
  host: string;
  port: number;
}

/** The URL of an address the server binds, or nothing when the port is still to be found. */
function urlOf({ host, port }: Pick<Bind, "host" | "port">, scheme = "http"): string {
  return port === 0 ? "" : `${scheme}://${host.includes(":") ? `[${host}]` : host}:${port}`;
}

/** `[server]` of a document with another address, and the URL that goes with it. */
export function movedTo(
  server: Readonly<Record<string, unknown>>,
  address: Partial<Pick<Bind, "host" | "port">>,
): Record<string, unknown> {
  if (Object.keys(address).length === 0) {
    return server;
  }
  const bind = { ...(SERVER_CONFIG_DEFAULTS.server as Bind), ...server, ...address };
  const scheme = String(bind.public_base_url).startsWith("https://") ? "https" : "http";
  return { ...server, ...address, public_base_url: urlOf(bind, scheme) };
}

/** The base of every link: as configured, or by the address that is bound, or else where the caller asked. */
export function publicBaseUrl(app: AppServices, { request, url }: Pick<RouteCall, "request" | "url">): string {
  const bind = settingsOf<Bind>(app, "server");
  const known = bind.public_base_url || urlOf(bind);
  if (known !== "") {
    return known.replace(/\/+$/, "");
  }
  // The client writes this header, and what is made of it goes only back to it.
  const host = request.headers.get("host");
  const named = host === null ? null : URL.parse(`http://${host}`);
  return named !== null && named.host === host?.toLowerCase() ? named.origin : url.origin;
}
