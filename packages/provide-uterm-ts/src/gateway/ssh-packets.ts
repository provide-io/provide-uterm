//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What `ssh2` can send to a client but has no method for.
 *
 * Its server sends one banner, before anybody offered a key, and gives one
 * reason for every end. A banner about the key that was offered, and the end of
 * a connection that offered too many, are written here with its own parts.
 */

import { createRequire } from "node:module";
import type { Connection } from "ssh2";

const USERAUTH_BANNER = 53;
/** `SSH_DISCONNECT_NO_MORE_AUTH_METHODS_AVAILABLE` */
const NO_MORE_AUTH_METHODS = 14;

/** The parts of the library that this needs. */
interface Protocol {
  _packetRW: {
    write: { allocStart: number; alloc(size: number): Uint8Array; finalize(packet: Uint8Array): Uint8Array };
  };
  disconnect(reason: number): void;
}

const { sendPacket } = createRequire(import.meta.url)("ssh2/lib/protocol/utils.js") as {
  sendPacket(protocol: Protocol, packet: Uint8Array): void;
};

const protocolOf = (client: Connection) => (client as unknown as { _protocol: Protocol })._protocol;

/** Show `text` to somebody who has not logged in yet (RFC 4252 section 5.4). */
export function sendBanner(client: Connection, text: string): void {
  const protocol = protocolOf(client);
  const said = Buffer.from(text);
  const { write } = protocol._packetRW;
  const start = write.allocStart;
  const packet = write.alloc(1 + 4 + said.length + 4);
  const content = Buffer.from(packet.buffer, packet.byteOffset, packet.byteLength).subarray(start);
  content.writeUInt8(USERAUTH_BANNER, 0);
  content.writeUInt32BE(said.length, 1);
  content.set(said, 5);
  // No language.
  content.writeUInt32BE(0, 5 + said.length);
  sendPacket(protocol, write.finalize(packet));
}

/** Tell somebody that they have offered too many keys. The connection is still to be ended. */
export function refuseMoreKeys(client: Connection): void {
  protocolOf(client).disconnect(NO_MORE_AUTH_METHODS);
}
