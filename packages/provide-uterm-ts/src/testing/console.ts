//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A console on the network, and a session that somebody has taken over. */

import { once } from "node:events";
import { type AddressInfo, createServer, type Socket } from "node:net";
import { expect, onTestFinished } from "vitest";
import type { BootstrappedServer } from "../server/bootstrap.ts";
import { ask } from "./served.ts";

/** What an RFB server says when nothing goes wrong, up to a screen of 8 by 4. */
export const RFB_GREETING = Buffer.concat([
  Buffer.from("RFB 003.008\n", "latin1"),
  Buffer.from([1, 1, 0, 0, 0, 0]),
  Buffer.from([0, 8, 0, 4, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]),
  Buffer.from([0, 0, 0, 1]),
  Buffer.from("x"),
]);

/** A server that greets with `greeting`, for as long as the test runs. */
export async function listeningConsole(greeting: Uint8Array = RFB_GREETING): Promise<{
  endpoint: string;
  /** Its connections, and all that came in on them. */
  sockets: Socket[];
  heard: number[];
}> {
  const sockets: Socket[] = [];
  const heard: number[] = [];
  const server = createServer((socket) => {
    sockets.push(socket);
    socket.on("error", () => undefined);
    socket.on("data", (data: Buffer) => {
      heard.push(...data);
    });
    socket.write(greeting);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  onTestFinished(() => {
    for (const socket of sockets) {
      socket.destroy();
    }
    server.close();
  });
  return { endpoint: `127.0.0.1:${(server.address() as AddressInfo).port}`, sockets, heard };
}

/** Take the session `s1` over as `who`, and give the path of the lease. */
export async function takenOver(server: BootstrappedServer, who: Record<string, string>): Promise<string> {
  server.hub.registerWorker("s1", { sendText: async () => undefined }, "hijack");
  const { status, body } = await ask(server, "POST", "/worker/s1/hijack/acquire", {}, who);
  expect(status).toBe(200);
  return `/worker/s1/hijack/${body.hijack_id}`;
}
