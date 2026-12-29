//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** What a client carries is for the server it was given, and for none that one names. */

import { once } from "node:events";
import { createServer, type IncomingMessage } from "node:http";
import type { AddressInfo } from "node:net";
import type { Duplex } from "node:stream";
import { describe, expect, it, onTestFinished } from "vitest";
import { runGatewaySession } from "../../gateway/index.ts";
import { connectTunnelSocket } from "../../tunnelclient/node-socket.ts";
import { connectWebSocket } from "./websocket.ts";

/** A server that answers every upgrade with `head`: where it is, and whether it was asked. */
async function answering(head: string) {
  const asked: string[] = [];
  const server = createServer();
  server.on("upgrade", (request: IncomingMessage, socket: Duplex) => {
    asked.push(String(request.url));
    socket.end(`HTTP/1.1 ${head}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n`);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  onTestFinished(() => void server.close());
  return { asked, at: `ws://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

const CLIENTS: Record<string, (url: string) => Promise<unknown>> = {
  tunnel: (url) => connectTunnelSocket(url, { Authorization: "Bearer token" }, new AbortController().signal),
  connector: (url) => connectWebSocket(url, { blockPrivate: false }),
  gateway: (url) =>
    runGatewaySession({ read: () => new Promise(() => undefined), write: async () => undefined }, url, {
      limits: { maxReconnects: 0 },
    }),
};

describe("a WebSocket that is redirected", () => {
  it.each(Object.entries(CLIENTS))("is opened nowhere else by the %s", async (name, open) => {
    const other = await answering("200 OK");
    for (const status of [301, 302, 303, 307, 308]) {
      const named = await answering(`${status} Moved\r\nLocation: ${other.at}/elsewhere`);
      const said = await open(`${named.at}/`).catch((error: Error) => error.message);
      expect(named.asked).toEqual(["/"]);
      if (name !== "gateway") {
        expect(said).toContain(String(status));
        expect(said).not.toContain("elsewhere");
      }
    }
    expect(other.asked).toEqual([]);
  });
});
