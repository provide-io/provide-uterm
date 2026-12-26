//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The connection to a console, whatever is then spoken over it. */

import type { Duplex } from "node:stream";
import { dialFirst, dialTcp } from "../egress/index.ts";
import { secure } from "../egress/tls.ts";

/** Where a console is, and how it is connected to. */
export interface ConsoleAddress {
  host: string;
  port: number;
  tls: boolean;
  /** Take whoever answers: a lab console with a certificate of its own. */
  tlsInsecure: boolean;
  connectTimeoutS: number;
  /** What TLS has to agree on that is spoken over it. */
  protocol?: string;
}

/** How the network is reached. */
export interface ConnectOptions {
  /** Connect to one address, or reject. */
  connect?: ((address: string, port: number) => Promise<Duplex>) | undefined;
  /** Certificates to trust instead of the platform's. */
  ca?: string | undefined;
  /** Aborted when it takes too long: no more is dialled then, and what is connected is closed. */
  over?: AbortSignal | undefined;
}

/**
 * Connect to the first of `addresses` that accepts.
 *
 * They are the ones the egress guard checked. The console's name is not
 * resolved again, a second answer being one nobody checked; it is what the
 * certificate has to carry.
 *
 * @throws When none accepts, or the one that does cannot be spoken to as `to` says.
 */
export async function connectConsole(
  addresses: readonly string[],
  to: ConsoleAddress,
  options: ConnectOptions,
): Promise<Duplex> {
  const { over } = options;
  const connect = options.connect ?? ((address, port) => dialTcp(address, port, to.connectTimeoutS, over));
  const connection = await dialFirst(addresses, async (address) => {
    over?.throwIfAborted();
    const connected = await connect(address, to.port);
    if (over?.aborted) {
      connected.destroy();
    }
    return connected;
  });
  over?.throwIfAborted();
  over?.addEventListener("abort", () => connection.destroy(over.reason as Error), { once: true });
  if (!to.tls) {
    return connection;
  }
  const timer = setTimeout(
    () => connection.destroy(new Error("timed out securing the connection")),
    to.connectTimeoutS * 1000,
  );
  try {
    return await secure(connection, {
      host: to.host,
      ca: options.ca,
      insecure: to.tlsInsecure,
      protocol: to.protocol,
    });
  } catch (error) {
    connection.destroy();
    throw error;
  } finally {
    clearTimeout(timer);
  }
}
