//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Where a server listens. */

import { lookup } from "node:dns/promises";
import { once } from "node:events";
import { type AddressInfo, isIP, type Server } from "node:net";

/**
 * Have `server` listen on `port` of `host`, and say where that is.
 *
 * A name with several addresses is its IPv4 one. The reference listens on all
 * of them, and a server here has one. `localhost` is often `::1` first, and on
 * a machine that has no other IPv6 address no client is told of that one.
 *
 * @throws {Error} When it cannot.
 */
export async function listenOn(server: Server, port: number, host: string): Promise<AddressInfo> {
  const isAddress = host === "" || isIP(host) !== 0;
  server.listen(port, isAddress ? host : (await lookup(host, { order: "ipv4first" })).address);
  await once(server, "listening");
  return server.address() as AddressInfo;
}
