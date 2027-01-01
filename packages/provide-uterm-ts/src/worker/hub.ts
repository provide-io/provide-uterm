//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** The optional network link has its own lifetime. Losing it never closes a PTY. */
import { WebSocket } from "ws";
import {
  encodeBridgeFrame,
  isPermanentConnectError,
  MAX_PROTOCOL_VERSION,
  MIN_PROTOCOL_VERSION,
  reconnectDelay,
  WORKER_REPLACED_CLOSE_CODE,
  WorkerLink,
  type WorkerLinkTarget,
} from "../bridge/index.ts";
import { ControlFrameDecoder } from "../control-channel/index.ts";
import { QUEUE_CAP } from "../pty/node-backend.ts";
import { getLogger } from "../telemetry/index.ts";

export function validateServer(server?: string, token?: string): void {
  if (token !== undefined && (!server || typeof token !== "string" || !/^[!-~]{1,8192}$/.test(token)))
    throw new RangeError("a worker token requires a server and a valid bearer value");
  if (server === undefined) return;
  const url = typeof server === "string" ? URL.parse(server) : null;
  if (
    !url?.hostname ||
    !/^(?:https?|wss?):\/\/[^/]/.test(server) ||
    url.port === "0" ||
    url.username ||
    url.password ||
    /[@?#\\\s]/.test(server)
  ) {
    throw new RangeError("worker server must be an HTTP(S) or WS(S) URL without credentials, query or fragment");
  }
}

export function connectHub(id: string, server: string, token: string | undefined, target: WorkerLinkTarget) {
  const logger = getLogger("provide.uterm.worker");
  let current: WebSocket | undefined;
  let retry: NodeJS.Timeout | undefined;
  let attempt = 0;
  function send(message: Record<string, unknown>): void {
    if (current?.readyState !== WebSocket.OPEN) return;
    const frame = encodeBridgeFrame(message);
    if (current.bufferedAmount + Buffer.byteLength(frame) > QUEUE_CAP) {
      current.terminate();
      return;
    }
    current.send(frame);
  }
  function connect(): void {
    const link = new WorkerLink({ workerId: id, managerUrl: server, worker: target });
    const decoder = new ControlFrameDecoder();
    const ws = new WebSocket(link.url, {
      perMessageDeflate: false,
      handshakeTimeout: 10_000,
      maxPayload: QUEUE_CAP,
      headers: token === undefined ? {} : { Authorization: `Bearer ${token}` },
    });
    current = ws;
    let permanent = false;
    link.onSend((frame) => {
      if (current === ws) send(frame);
    });
    ws.once("open", () => {
      attempt = 0;
      send({
        type: "worker_hello",
        input_mode: "hijack",
        protocol: { min: MIN_PROTOCOL_VERSION, max: MAX_PROTOCOL_VERSION },
      });
    });
    ws.on("message", async (raw) => {
      ws.pause();
      try {
        for (const chunk of decoder.feed(raw.toString())) {
          if (current !== ws || ws.readyState !== WebSocket.OPEN) return;
          if (chunk.kind === "data") await link.handleData(chunk.data);
          else await link.handleControl(chunk.control);
        }
        ws.resume();
      } catch {
        ws.terminate();
      }
    });
    ws.on("unexpected-response", (request, response) => {
      permanent = isPermanentConnectError(response.statusCode);
      response.destroy();
      request.destroy();
      ws.terminate();
    });
    ws.on("error", () => ws.terminate());
    ws.once("close", (code) => {
      if (current !== ws) return;
      current = undefined;
      void link.handleDisconnect();
      if (permanent || code === WORKER_REPLACED_CLOSE_CODE) {
        logger.warn({ code }, "worker_hub_refused");
        return;
      }
      const delay = reconnectDelay(attempt++);
      logger.warn({ code, delay }, "worker_hub_reconnecting");
      retry = setTimeout(connect, delay * 1000);
    });
  }
  connect();
  return {
    output(data: string) {
      if (data) send({ type: "term", data });
    },
    close() {
      clearTimeout(retry);
      const ws = current;
      current = undefined;
      ws?.terminate();
    },
  };
}
