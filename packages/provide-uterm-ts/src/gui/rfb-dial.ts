//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * How a console's target says it is dialled, and the dial.
 *
 * Port of the dialling half of `provide.uterm.server.vnc_upstream`. TLS is
 * asked for with an `rfbs://` endpoint or with `tls` (or `ssl`) in the
 * target's settings, and is verified unless `tls_insecure` (or `ssl_insecure`)
 * says otherwise. A console that asks for it is never spoken to without.
 */

import type { Duplex } from "node:stream";
import { dialFirst, dialTcp } from "../egress/index.ts";
import { secure } from "../egress/tls.ts";
import { type GraphicalTarget, parseRfbEndpoint } from "../graphical/index.ts";
import { pyFloat } from "../pycompat/index.ts";

/** How long a console may take to accept a connection, and then to secure it. */
export const RFB_CONNECT_TIMEOUT_S = 5.0;

/** The longest a target may have it take: whoever stops the server waits for it. */
export const MAX_RFB_CONNECT_TIMEOUT_S = 60.0;

/** The endpoint form that asks for TLS. */
const TLS_SCHEME = "rfbs://";

/** The words that mean yes. Any other means no, as in the reference. */
const TRUE_WORDS: ReadonlySet<string> = new Set(["1", "true", "yes", "on"]);

/** Where a console is, and how it is spoken to. */
export interface RfbDial {
  host: string;
  port: number;
  tls: boolean;
  /** Take whoever answers: a lab console with a certificate of its own. */
  tlsInsecure: boolean;
  connectTimeoutS: number;
}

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
export function rfbDialOf(target: GraphicalTarget): RfbDial {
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

/** How the dial reaches the network. */
export interface RfbDialOptions {
  /** Connect to one address, or reject. */
  connect?: ((address: string, port: number) => Promise<Duplex>) | undefined;
  /** Certificates to trust instead of the platform's. */
  ca?: string | undefined;
}

/**
 * Open a stream to the first of `addresses` that accepts a connection.
 *
 * They are the ones the egress guard checked. The console's name is not
 * resolved again, a second answer being one nobody checked; it is what the
 * certificate has to carry.
 *
 * @throws When none accepts, or the one that does cannot be spoken to as `dial` says.
 */
export async function openRfb(addresses: readonly string[], dial: RfbDial, options: RfbDialOptions): Promise<Duplex> {
  const connect = options.connect ?? ((address, port) => dialTcp(address, port, dial.connectTimeoutS));
  const connection = await dialFirst(addresses, (address) => connect(address, dial.port));
  if (!dial.tls) {
    return connection;
  }
  const timer = setTimeout(
    () => connection.destroy(new Error("timed out securing the connection")),
    dial.connectTimeoutS * 1000,
  );
  try {
    return await secure(connection, { host: dial.host, ca: options.ca, insecure: dial.tlsInsecure });
  } catch (error) {
    connection.destroy();
    throw error;
  } finally {
    clearTimeout(timer);
  }
}
