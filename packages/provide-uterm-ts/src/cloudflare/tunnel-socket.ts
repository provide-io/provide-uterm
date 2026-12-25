//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a session and the agent of a tunnel tell each other.
 *
 * Port of `provide.uterm.cloudflare.api.tunnel_routes`, and for what the agent
 * is sent, of `send_worker` of the hosted server: the agent is told what
 * somebody typed as the bytes themselves, and what they decided about a request
 * on the channel of the requests. It has nothing to pause or to step, so of
 * that it hears nothing.
 */

import { ControlFrameDecoder, encodeControlFrame } from "../control-channel/index.ts";
import { pyJsonDumps } from "../pycompat/index.ts";
import {
  CHANNEL_HTTP,
  decodeControl,
  decodeFrame,
  encodeFrame,
  isControl,
  isEof,
  TunnelProtocolError,
} from "../tunnel/protocol.ts";
import type { Session } from "./session.ts";
import { wallNow } from "./workerd.ts";

/** How much of what a tunnel showed is kept for whoever arrives next, in characters. */
export const TUNNEL_SCREEN_CHARS = 32_768;

/** What the types of the messages on the channel of the requests begin with. */
const HTTP_TYPE = "http_";

/** Take one message off a tunnel's socket. */
export async function handleTunnelMessage(session: Session, message: Uint8Array): Promise<void> {
  const { workerId } = session.state;
  if (message.byteLength > session.config.limits.max_ws_message_bytes) {
    console.warn(`tunnel frame of ${message.byteLength} bytes is too large worker_id=${workerId}`);
    return;
  }
  try {
    await handleFrame(session, message);
  } catch (error) {
    if (!(error instanceof TunnelProtocolError)) {
      throw error;
    }
    // The next one may well be good.
    console.warn(`tunnel frame that cannot be read worker_id=${workerId}: ${error.message}`);
  }
}

async function handleFrame(session: Session, message: Uint8Array): Promise<void> {
  const frame = decodeFrame(message);
  if (isControl(frame)) {
    await obey(session, decodeControl(frame.payload));
  } else if (isEof(frame) || frame.payload.length === 0) {
    // A channel that ends says nothing to whoever is watching.
  } else if (frame.channel === CHANNEL_HTTP) {
    session.publish(httpMessage(frame.payload));
  } else {
    show(session, Buffer.from(frame.payload).toString("utf-8"));
  }
}

/** Do what the agent says about the tunnel itself. */
async function obey(session: Session, message: Record<string, unknown>): Promise<void> {
  const { state } = session;
  if (message.type === "error") {
    console.warn(`the agent of a tunnel reports an error worker_id=${state.workerId}`);
  }
  if (message.type !== "open") {
    return;
  }
  const mode = message.input_mode ?? "open";
  // Somebody holds the keyboard, so it cannot become everybody's.
  if (mode === "hijack" || (mode === "open" && state.hijack.session === undefined)) {
    state.inputMode = mode;
    await session.broadcastHijackState();
  }
}

/**
 * A message about a request, as it goes to whoever is watching.
 *
 * It goes out under its own type, so it can only be about a request: another
 * would be taken for one of the session's own.
 */
function httpMessage(payload: Uint8Array): Record<string, unknown> {
  const message = decodeControl(payload);
  if (typeof message.type !== "string" || !message.type.startsWith(HTTP_TYPE)) {
    throw new TunnelProtocolError("not about a request");
  }
  const shown = { ...message, _channel: "http" };
  try {
    new ControlFrameDecoder().feed(encodeControlFrame(shown));
  } catch {
    // Nobody could be sent it, and it would be among the events all the same.
    throw new TunnelProtocolError("more than a frame holds");
  }
  return shown;
}

/** Show what came out of the tunnel, and keep the last of it. */
function show(session: Session, data: string): void {
  const ts = wallNow();
  session.publish({ type: "term", data, ts });
  const before = String(session.state.snapshot?.screen ?? "");
  session.state.showing({ type: "snapshot", screen: (before + data).slice(-TUNNEL_SCREEN_CHARS), ts });
}

/** How the agent of a tunnel is sent a frame, or nothing for one that it has no use for. */
export function frameForTunnel(frame: Record<string, unknown>): Uint8Array | undefined {
  const type = String(frame.type);
  if (type.startsWith(HTTP_TYPE)) {
    return encodeFrame(CHANNEL_HTTP, Buffer.from(pyJsonDumps(frame)));
  }
  return type === "input" ? Buffer.from(String(frame.data)) : undefined;
}
