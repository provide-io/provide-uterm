//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** Every WebSocket of the servers and the clients, when its other end is gone without a word. */

import { generateKeyPairSync } from "node:crypto";
import { once } from "node:events";
import type { AddressInfo } from "node:net";
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from "vitest";
import { WebSocket, WebSocketServer } from "ws";
import { WS_PING_INTERVAL } from "../defaults/index.ts";
import { ServerClient } from "../gateway/server-client.ts";
import { runGatewaySession } from "../gateway/session.ts";
import { startWebSocketServer } from "../gateway/ws-server.ts";
import { connectWebSocket } from "../server/connect/websocket.ts";
import { serveApp } from "../server/node-http.ts";
import { connectTunnelSocket } from "../tunnelclient/node-socket.ts";
import { keepAlive } from "./keep-alive.ts";

const HOST = "127.0.0.1";
const GONE = [1011, Buffer.from("keepalive ping timeout")];
const INTERVAL_MS = WS_PING_INTERVAL * 1000;

beforeEach(() => void vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] }));
afterEach(() => void vi.useRealTimers());

/** The far end of a client of ours. */
async function called(call: (url: string) => unknown): Promise<WebSocket> {
  const server = new WebSocketServer({ host: HOST, port: 0 });
  onTestFinished(() => void server.close());
  await once(server, "listening");
  const connection = once(server, "connection");
  const calling = call(`ws://${HOST}:${(server.address() as AddressInfo).port}/`);
  const [far] = (await connection) as [WebSocket];
  onTestFinished(() => far.terminate());
  await calling;
  return far;
}

/** The far end of a server of ours. */
async function dialled({ port, close }: { port: number; close: () => Promise<void> }): Promise<WebSocket> {
  onTestFinished(close);
  const far = new WebSocket(`ws://${HOST}:${port}/`);
  onTestFinished(() => far.terminate());
  await once(far, "open");
  return far;
}

const hold = () => new Promise<never>(() => undefined);

const SOCKETS: Record<string, () => Promise<WebSocket>> = {
  "the server's": async () =>
    dialled(
      await serveApp({
        handle: async () => new Response(),
        upgrade: async () => async (connection) => void (await connection.receive(3600)),
        start: async () => async () => undefined,
      }),
    ),
  "a gateway's server's": async () => dialled(await startWebSocketServer(hold, { host: HOST, port: 0 })),
  "that of a tunnel": () => called((url) => connectTunnelSocket(url, {}, new AbortController().signal)),
  "a session's": () => called((url) => connectWebSocket(url, { blockPrivate: false })),
  "a gateway's client's": () => called((url) => void runGatewaySession({ read: hold, write: async () => {} }, url)),
  "an SSH gateway's": () =>
    called((url) => {
      const { privateKey: key } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
      const client = new ServerClient({ url: url.replace("ws", "http"), gatewayId: "office", key });
      return client.terminal({ fingerprint: `SHA256:${"A".repeat(43)}`, address: HOST }, "s");
    }),
};

it.each(Object.entries(SOCKETS))("%s is closed", async (_whose, open) => {
  const far = await open();
  // It gets the question, and nobody is there to answer.
  far.pause();
  // Timers of the opening are done, and the guard is set.
  await vi.waitFor(() => expect(vi.getTimerCount()).toBeGreaterThan(0));
  vi.advanceTimersByTime(2 * INTERVAL_MS);
  const closed = once(far, "close");
  far.resume();
  expect(await closed).toEqual(GONE);
});

/** Both ends of a socket, the near one looked after. */
async function pair() {
  let near!: WebSocket;
  const far = await called(async (url) => {
    near = new WebSocket(url);
    await once(near, "open");
    keepAlive(near);
  });
  const isOpen = () => near.readyState === WebSocket.OPEN;
  return { near, far, isOpen };
}

it("asks again and again, for as long as there is an answer", async () => {
  const { near, far, isOpen } = await pair();
  for (let time = 0; time < 3; time += 1) {
    const answered = once(near, "pong");
    vi.advanceTimersByTime(INTERVAL_MS);
    await answered;
  }
  expect(isOpen()).toBe(true);
  far.terminate();
  await once(near, "close");
  expect(vi.getTimerCount()).toBe(0);
});

it("takes whatever it hears for an answer", async () => {
  const { near, far, isOpen } = await pair();
  const asked = once(far, "ping");
  Object.assign(far, { pong: () => undefined });
  vi.advanceTimersByTime(INTERVAL_MS);
  await asked;
  const heard = once(near, "message");
  far.send("busy");
  await heard;
  vi.advanceTimersByTime(INTERVAL_MS);
  expect(isOpen()).toBe(true);
  vi.advanceTimersByTime(INTERVAL_MS);
  expect(isOpen()).toBe(false);
});

it("holds nobody to an answer that waits behind what is not read yet", async () => {
  const { near, isOpen } = await pair();
  near.pause();
  vi.advanceTimersByTime(3 * INTERVAL_MS);
  expect(isOpen()).toBe(true);
  // Now it can be read, and the next time it has to be there.
  near.resume();
  vi.advanceTimersByTime(INTERVAL_MS);
  expect(isOpen()).toBe(true);
});

it("does not wait for one that is gone", async () => {
  const { near, far } = await pair();
  far.pause();
  vi.advanceTimersByTime(2 * INTERVAL_MS);
  const began = performance.now();
  await once(near, "close");
  expect(performance.now() - began).toBeLessThan(5000);
  expect(vi.getTimerCount()).toBe(0);
});
