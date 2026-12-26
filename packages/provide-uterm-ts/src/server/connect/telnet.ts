//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Telnet, over a socket of this machine's. */

import type { Socket } from "node:net";
import type { TelnetConnectorTransport } from "../../connectors/index.ts";
import { EgressBlockedError } from "../../egress/index.ts";
import { type TelnetSocket, TelnetTransport } from "../../transports/index.ts";
import { ByteReader, writeAll } from "./byte-reader.ts";
import { dialTarget, type TargetPolicy } from "./dial-target.ts";

/** A socket, as the telnet client drives one. */
export function telnetSocket(socket: Socket): TelnetSocket {
  const reader = new ByteReader(socket);
  const address = socket.remoteAddress;
  return {
    get closing() {
      return socket.destroyed;
    },
    read: (maxBytes) => reader.take(maxBytes),
    write: (data) => writeAll(socket, data),
    close: async () => {
      socket.destroy();
    },
    peerAddress: () => address,
  };
}

/** A telnet client that goes where `policy` lets it. */
export function telnetTransport(policy: TargetPolicy): TelnetConnectorTransport {
  const transport = new TelnetTransport({
    connect: async (host, port, timeoutMs) => telnetSocket(await dialTarget(host, port, timeoutMs / 1000, policy)),
  });
  return {
    connect: (host, port) =>
      transport.connect(host, port).catch((error: Error) => {
        // Off limits is not the same as down, and only the one is worth another try.
        throw error.cause instanceof EgressBlockedError ? error.cause : error;
      }),
    disconnect: () => transport.disconnect(),
    isConnected: () => transport.isConnected(),
    peerIp: () => transport.peerIp(),
    receive: (size, timeoutMs) => transport.receive(size, timeoutMs),
    send: (data) => transport.send(data),
  };
}
