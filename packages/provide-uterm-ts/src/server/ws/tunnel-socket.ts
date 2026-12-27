//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * A program elsewhere that shares its terminal or its web server: `/tunnel/{worker_id}`.
 *
 * Port of `provide.uterm.tunnel.fastapi_routes`. To the hub it is a worker like
 * any other. What the two say to each other is in the binary frames of
 * `src/tunnel/protocol.ts`, and what the hub has to say to workers and a tunnel
 * knows nothing of, such as a pause, goes no further.
 */

import { ControlFrameDecoder, encodeControlFrame } from "../../control-channel/index.ts";
import type { WorkerSocket } from "../../hub/index.ts";
import { pyJsonDumps } from "../../pycompat/index.ts";
import { diagnosticCode } from "../../telemetry/error-code.ts";
import {
  CHANNEL_DATA,
  CHANNEL_HTTP,
  decodeControl,
  decodeFrame,
  encodeFrame,
  isControl,
  isEof,
  type TunnelFrame,
} from "../../tunnel/index.ts";
import type { SessionHub } from "../session-hub.ts";
import { acceptWorkerOutput, InvalidWorkerFrameError, sendable, workerSnapshotFrame } from "../worker-inbound.ts";
import { type SocketConnection, WS_IDLE_TIMEOUT_S } from "./connection.ts";
import { attachWorker } from "./worker-socket.ts";

/** What a browser may have done to the exchanges of a web server that is shared. */
const HTTP_CONTROLS: ReadonlySet<unknown> = new Set(["http_action", "http_intercept_toggle", "http_inspect_toggle"]);

/** The program at the other end, as the hub writes to it. */
class TunnelAgent implements WorkerSocket {
  readonly isTunnel = true;
  readonly #connection: SocketConnection;
  readonly #decoder = new ControlFrameDecoder();

  constructor(connection: SocketConnection) {
    this.#connection = connection;
  }

  async sendText(payload: string): Promise<void> {
    for (const chunk of this.#decoder.feed(payload)) {
      if (chunk.kind === "data") {
        await this.#send(CHANNEL_DATA, chunk.data);
      } else if (HTTP_CONTROLS.has(chunk.control.type)) {
        await this.#send(CHANNEL_HTTP, pyJsonDumps(chunk.control, { sortKeys: false }));
      }
    }
  }

  close(code: number, reason?: string): void {
    this.#connection.close(code, reason);
  }

  #send(channel: number, text: string): Promise<void> {
    return this.#connection.sendBytes(encodeFrame(channel, new TextEncoder().encode(text)));
  }
}

/** Who is to serve which session. */
export interface TunnelArrival {
  workerId: string;
  arrival: number;
  terminal?: boolean;
  /** Told when the program is there, and when none is any more. */
  onConnected: (connected: boolean) => void;
}

/** Attach the program that shares a session, and was let in, for as long as it stays connected. */
export async function serveTunnel(
  hub: SessionHub,
  connection: SocketConnection,
  { workerId, arrival, onConnected, terminal = true }: TunnelArrival,
): Promise<void> {
  const agent = new TunnelAgent(connection);
  let joined = false;
  try {
    await attachWorker(hub, workerId, agent, arrival, async () => {
      joined = true;
      onConnected(true);
      await converse(hub, workerId, connection, agent, terminal);
    });
  } finally {
    // Not when this one gave way: the later one is connected.
    if (joined && hub.registry.get(workerId)?.workerWs === undefined) {
      onConnected(false);
    }
  }
}

/** Unicode code points, as in the reference. */
export const SHARE_SCREEN_CHARS = 32_768;

function sharedScreen(before: string, data: string): string {
  const text = before + data;
  if (text.length <= SHARE_SCREEN_CHARS) return text;
  // Even a non-BMP character uses at most two UTF-16 units. Limit
  // temporary storage and avoid keeping a slice of a large source buffer.
  return [...text.slice(-2 * SHARE_SCREEN_CHARS)].slice(-SHARE_SCREEN_CHARS).join("");
}

/** Take what the program sends until it leaves, or another has its place. */
async function converse(
  hub: SessionHub,
  workerId: string,
  connection: SocketConnection,
  agent: TunnelAgent,
  terminal: boolean,
): Promise<void> {
  // One for each channel: a character may be split between two messages.
  const decoders = new Map<number, TextDecoder>();
  const show = async (channel: number, data: string) => {
    if (data !== "") {
      const now = hub.wallNow();
      if (terminal && channel === CHANNEL_DATA) {
        const state = hub.registry.get(workerId);
        if (state?.workerWs !== agent) return;
        const screen = sharedScreen(String(state.lastSnapshot?.screen ?? ""), data);
        state.lastSnapshot = { type: "snapshot", screen, ts: now };
      }
      await acceptWorkerOutput({ hub, workerId, socket: agent, now }, data);
    }
  };
  /** Give out what a channel has begun and will not end. */
  const finish = async (channel: number) => show(channel, decoders.get(channel)?.decode() ?? "");
  for (;;) {
    const raw = await connection.receiveMessage(WS_IDLE_TIMEOUT_S);
    if (hub.registry.get(workerId)?.workerWs !== agent) {
      return;
    }
    if (raw === undefined) {
      for (const channel of decoders.keys()) {
        await finish(channel);
      }
      return;
    }
    const about = { worker_id: workerId };
    if (typeof raw === "string") {
      hub.logger.warn(about, "tunnel_text_message");
      continue;
    }
    if (raw.length < 2) {
      continue;
    }
    const frame = decodeFrame(raw);
    if (isControl(frame)) {
      await acceptControl(hub, workerId, agent, frame);
    } else if (isEof(frame)) {
      hub.logger.info({ ...about, channel: frame.channel }, "tunnel_eof");
      await finish(frame.channel);
    } else if (frame.channel === CHANNEL_HTTP) {
      await acceptHttp(hub, workerId, frame);
    } else {
      const decoder = decoders.get(frame.channel) ?? new TextDecoder("utf-8", { ignoreBOM: true });
      decoders.set(frame.channel, decoder);
      await show(frame.channel, decoder.decode(frame.payload, { stream: true }));
    }
  }
}

/** What the program says of itself, and its screen. */
async function acceptControl(
  hub: SessionHub,
  workerId: string,
  agent: TunnelAgent,
  { payload }: TunnelFrame,
): Promise<void> {
  const about = { worker_id: workerId };
  let message: Record<string, unknown>;
  try {
    message = decodeControl(payload);
  } catch {
    hub.logger.warn(about, "tunnel_bad_control");
    return;
  }
  switch (message.type) {
    case "open": {
      const { input_mode: mode = "open" } = message;
      if ((mode === "hijack" || mode === "open") && hub.connections.setWorkerHello(workerId, mode)) {
        await hub.router.broadcastHijackState(workerId);
      }
      hub.logger.info(about, "tunnel_open");
      return;
    }
    case "resize":
    case "close":
      hub.logger.info(about, `tunnel_${message.type}`);
      return;
    case "snapshot":
      try {
        const snapshot = workerSnapshotFrame(message, hub.wallNow());
        await hub.showSnapshot(workerId, snapshot, agent);
      } catch (error) {
        if (!(error instanceof InvalidWorkerFrameError)) {
          throw error;
        }
        hub.logger.warn({ ...about, error: "InvalidWorkerFrameError" }, "tunnel_bad_snapshot");
      }
      return;
    default:
      hub.logger.info(about, "tunnel_unknown_control");
  }
}

/** An exchange of the web server that is shared: to the browsers, and into the events. */
async function acceptHttp(hub: SessionHub, workerId: string, { payload }: TunnelFrame): Promise<void> {
  let message: Record<string, unknown>;
  try {
    message = httpMessage(payload);
  } catch (error) {
    hub.logger.warn(
      {
        worker_id: workerId,
        error: error instanceof InvalidWorkerFrameError ? "InvalidWorkerFrameError" : diagnosticCode(error),
      },
      "tunnel_bad_http_frame",
    );
    return;
  }
  hub.store.touchActivity(workerId);
  await hub.router.broadcast(workerId, message);
  await hub.appendEvent(workerId, (message.type as string | undefined) ?? "http", message);
}

/**
 * The message of an HTTP frame, as it goes to the browsers.
 *
 * Only one about HTTP: with a free choice of type the program could forge what
 * only the server says, such as who holds the terminal.
 *
 * @throws For one the browsers could not read, which would end their connections.
 */
export function httpMessage(payload: Uint8Array): Record<string, unknown> {
  const message = decodeControl(payload);
  const { type = "http" } = message;
  if (typeof type !== "string" || !type.startsWith("http")) {
    throw new InvalidWorkerFrameError("not a message about HTTP");
  }
  const shown = sendable({ ...message, _channel: "http" });
  new ControlFrameDecoder().feed(encodeControlFrame(shown));
  return shown;
}
