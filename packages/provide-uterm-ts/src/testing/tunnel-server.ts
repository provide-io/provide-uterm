//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A server that gives out tunnels, as its clients see one. */

import { once } from "node:events";
import { createServer, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import type { AddressInfo } from "node:net";
import { onTestFinished, vi } from "vitest";
import { type WebSocket, WebSocketServer } from "ws";
import { CHANNEL_CONTROL, decodeControl, decodeFrame, encodeFrame, type TunnelFrame } from "../tunnel/index.ts";

/** The other end of one tunnel. */
export interface ServedTunnel {
  ws: WebSocket;
  headers: IncomingHttpHeaders;
  frames: TunnelFrame[];
  /** The control messages. */
  controls(): Record<string, unknown>[];
  /** Everything that came on `channel`, as text. */
  text(channel: number): string;
  /** Say `text` on `channel`. */
  say(channel: number, text: string | Uint8Array, flags?: number): void;
}

export interface TunnelServer {
  url: string;
  /** What was asked for, and how. */
  asked: { path: string; body: Record<string, unknown>; headers: IncomingHttpHeaders }[];
  tunnels: ServedTunnel[];
  /** The first tunnel, once it is there. */
  tunnel(): Promise<ServedTunnel>;
}

/** What it answers, unless a test says otherwise: everything there is. */
export const ANSWER = {
  tunnel_id: "t1",
  share_url: "https://uterm.example/s/view",
  control_url: "https://uterm.example/s/control",
  ws_endpoint: "/tunnel/t1",
  worker_token: "worker-token",
  expires_at: 1_800_000_000.5,
};

export type Answer = { status?: number; headers?: Record<string, string>; body: string | Record<string, unknown> };

/** Start one that answers as told. */
export async function tunnelServer(answer: Answer | "nothing" = { body: ANSWER }): Promise<TunnelServer> {
  const asked: TunnelServer["asked"] = [];
  const tunnels: ServedTunnel[] = [];
  const http = createServer(async (request, response) => {
    let body = "";
    for await (const chunk of request) {
      body += chunk;
    }
    asked.push({ path: request.url as string, body: JSON.parse(body), headers: request.headers });
    if (answer !== "nothing") {
      response
        .writeHead(answer.status ?? 200, answer.headers)
        .end(typeof answer.body === "string" ? answer.body : JSON.stringify(answer.body));
    }
  });
  const sockets = new WebSocketServer({ server: http });
  sockets.on("connection", (ws: WebSocket, { headers }: IncomingMessage) => {
    const frames: TunnelFrame[] = [];
    ws.on("message", (data: Buffer) => frames.push(decodeFrame(data)));
    ws.on("error", () => undefined);
    tunnels.push({
      ws,
      headers,
      frames,
      controls: () => frames.filter(({ channel }) => channel === CHANNEL_CONTROL).map((f) => decodeControl(f.payload)),
      text: (channel) =>
        Buffer.concat(frames.filter((frame) => frame.channel === channel).map(({ payload }) => payload)).toString(),
      say: (channel, text, flags) => ws.send(encodeFrame(channel, Buffer.from(text as string), flags)),
    });
  });
  http.listen(0, "127.0.0.1");
  await once(http, "listening");
  onTestFinished(() => {
    for (const { ws } of tunnels) {
      ws.terminate();
    }
    sockets.close();
    http.close();
    http.closeAllConnections();
  });
  return {
    url: `http://127.0.0.1:${(http.address() as AddressInfo).port}`,
    asked,
    tunnels,
    async tunnel() {
      await vi.waitFor(() => {
        if (tunnels.length === 0) {
          throw new Error("no tunnel yet");
        }
      });
      return tunnels[0] as ServedTunnel;
    },
  };
}
