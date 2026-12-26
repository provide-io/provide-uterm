//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How an RFB console's target says it is dialled.
 *
 * Port of `dial_config_from_target` of `provide.uterm.server.vnc_upstream`. TLS is
 * asked for with an `rfbs://` endpoint or with `tls` (or `ssl`) in the
 * target's settings, and is verified unless `tls_insecure` (or `ssl_insecure`)
 * says otherwise. A console that asks for it is never spoken to without.
 */

import { type GraphicalTarget, parseRfbEndpoint } from "../graphical/index.ts";
import { pyFloat } from "../pycompat/index.ts";
import type { ConsoleAddress } from "./connect.ts";

/** How long a console may take to accept a connection, and then to secure it. */
export const RFB_CONNECT_TIMEOUT_S = 5.0;

/** The longest a target may have it take: whoever stops the server waits for it. */
export const MAX_RFB_CONNECT_TIMEOUT_S = 60.0;

/** The endpoint form that asks for TLS. */
const TLS_SCHEME = "rfbs://";

/** The words that mean yes. Any other means no, as in the reference. */
const TRUE_WORDS: ReadonlySet<string> = new Set(["1", "true", "yes", "on"]);

/** A setting as the yes or no it stands for. */
function yes(value: unknown): boolean {
  if (typeof value === "string") {
    return TRUE_WORDS.has(value.trim().toLowerCase());
  }
  return value === true || (typeof value === "number" && value !== 0);
}

/** A setting as a wait in seconds; anything that is none is the default. */
function wait(value: unknown): number {
  const seconds = typeof value === "string" ? pyFloat(value) : typeof value === "object" ? undefined : Number(value);
  return seconds !== undefined && seconds > 0 ? Math.min(seconds, MAX_RFB_CONNECT_TIMEOUT_S) : RFB_CONNECT_TIMEOUT_S;
}

/**
 * What `target` says about how it is dialled.
 *
 * @throws When its endpoint names no host and port.
 */
export function rfbDialOf(target: GraphicalTarget): ConsoleAddress {
  const { config } = target;
  const endpoint = (target.endpoint ?? "").trim();
  const asksForTls = endpoint.toLowerCase().startsWith(TLS_SCHEME);
  const [host, port] = parseRfbEndpoint(asksForTls ? `rfb://${endpoint.slice(TLS_SCHEME.length)}` : endpoint);
  return {
    host,
    port,
    tls: asksForTls || yes(config.tls) || yes(config.ssl),
    tlsInsecure: yes(config.tls_insecure) || yes(config.ssl_insecure),
    connectTimeoutS: wait(config.connect_timeout_s),
  };
}
