//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * TLS over a connection that is already open.
 *
 * Absent from the barrel, as `send.ts` is: whoever secures a connection
 * imports it by path.
 */

import { isIP } from "node:net";
import type { Duplex } from "node:stream";
import { connect as tlsConnect } from "node:tls";

/** Who has to be at the other end. */
export interface TlsPeer {
  /** The name its certificate has to carry. */
  host: string;
  /** Certificates to trust instead of the platform's. */
  ca?: string | undefined;
  /** Take whoever answers. Only for a peer whose operator said so. */
  insecure?: boolean;
  /** What has to be spoken over it, by its ALPN name. */
  protocol?: string | undefined;
}

/** TLS over `connection`, once the peer has proved to be at the other end. */
export function secure(connection: Duplex, peer: TlsPeer): Promise<Duplex> {
  const { host, ca, insecure = false, protocol } = peer;
  return new Promise((resolve, reject) => {
    const secured = tlsConnect({
      socket: connection,
      ca,
      ...(protocol !== undefined && { ALPNProtocols: [protocol] }),
      // Both said out loud, since the environment can lower the defaults.
      minVersion: "TLSv1.2",
      rejectUnauthorized: !insecure,
      // A name is indicated to the server; an address may not be, and is only
      // looked for in the certificate.
      ...(isIP(host) === 0 ? { servername: host } : { host }),
    });
    secured.on("error", reject);
    secured.once("secureConnect", () => {
      if (protocol === undefined || secured.alpnProtocol === protocol) {
        resolve(secured);
      } else {
        reject(new Error(`the server does not speak ${protocol}`));
      }
    });
  });
}
