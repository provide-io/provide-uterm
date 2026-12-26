//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/**
 * What a session and the agent of a tunnel tell each other.
 *
 * Port of `provide.uterm.cloudflare.api.tunnel_routes`, and for what the agent
 * is sent, of `send_worker` of the hosted server: the agent is told what
 * somebody typed on the channel of the terminal, and what they decided about a
 * request on that of the requests. It has nothing to pause or to step, so of
 * that it hears nothing.
 */

import { ControlFrameDecoder, encodeControlFrame } from "../control-channel/index.ts";
import { pyJsonDumps } from "../pycompat/index.ts";
import {
  CHANNEL_DATA,
  CHANNEL_HTTP,
  decodeControl,
  decodeFrame,
  encodeFrame,
  isControl,
  isEof,
  TunnelProtocolError,
} from "../tunnel/protocol.ts";
import type { Session } from "./session.ts";
import { type RuntimeSocket, wallNow } from "./workerd.ts";

/** How much of what a tunnel showed is kept for whoever arrives next, in characters. */
export const TUNNEL_SCREEN_CHARS = 32_768;

/** What the types of the messages on the channel of the requests begin with. */
const HTTP_TYPE = "http";

/** Half a character: a surrogate without the other one. */
const LONE_SURROGATE = /\p{Cs}/u;

/** What is said of a message that nobody could be sent. */
const NOT_IN_A_FRAME = "not what a frame holds";

/** Take one message off a tunnel's socket. */
export async function handleTunnelMessage(session: Session, socket: RuntimeSocket, message: Uint8Array): Promise<void> {
  const { workerId } = session.state;
  if (message.byteLength > session.config.limits.max_ws_message_bytes) {
    console.warn(`tunnel frame of ${message.byteLength} bytes is too large worker_id=${workerId}`);
    return;
  }
  try {
    const unfinished: Channels = agents.get(socket) ?? new Map();
    agents.set(socket, unfinished);
    await handleFrame(session, unfinished, message);
  } catch (error) {
    if (!(error instanceof TunnelProtocolError)) {
      throw error;
    }
    // The next one may well be good.
    console.warn(`tunnel frame that cannot be read worker_id=${workerId}: ${error.message}`);
  }
}

async function handleFrame(session: Session, unfinished: Channels, message: Uint8Array): Promise<void> {
  const frame = decodeFrame(message);
  if (isControl(frame)) {
    await obey(session, decodeControl(frame.payload));
  } else if (isEof(frame)) {
    // A channel that ends says nothing else to whoever is watching.
    finishChannel(session, unfinished, frame.channel);
  } else if (frame.channel === CHANNEL_HTTP) {
    // Nor does one that is silent.
    if (frame.payload.length > 0) {
      session.publish(httpMessage(frame.payload));
    }
  } else {
    let text = unfinished.get(frame.channel);
    if (text === undefined) {
      text = new TextDecoder("utf-8", { ignoreBOM: true });
      unfinished.set(frame.channel, text);
    }
    say(session, text.decode(frame.payload, { stream: true }));
  }
}

/** The channels of a socket that carry text, and what is there of a character that is not complete. */
type Channels = Map<number, InstanceType<typeof TextDecoder>>;

/** Of each agent that is connected. Not for longer than the runtime lasts. */
const agents = new WeakMap<RuntimeSocket, Channels>();

/** Show the part of a character of which there is no more to come. */
function finishChannel(session: Session, channels: Channels, channel: number): void {
  say(session, channels.get(channel)?.decode() ?? "");
}

/** The same for all that a tunnel's agent leaves behind when it goes. */
export function finishTunnel(session: Session, socket: RuntimeSocket): void {
  const channels: Channels = agents.get(socket) ?? new Map();
  for (const channel of channels.keys()) {
    finishChannel(session, channels, channel);
  }
}

function say(session: Session, text: string): void {
  if (text !== "") {
    showOutput(session, text);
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

/** Throw for what is in JSON, but cannot be sent on in it: a number that is not finite, and half a character. */
function requireSendable(name: string, value: unknown): unknown {
  const infinite = value === Number.POSITIVE_INFINITY || value === Number.NEGATIVE_INFINITY;
  if (infinite || LONE_SURROGATE.test(name) || (typeof value === "string" && LONE_SURROGATE.test(value))) {
    throw new TunnelProtocolError(NOT_IN_A_FRAME);
  }
  return value;
}

/**
 * A message about a request, as it goes to whoever is watching.
 *
 * It goes out under its own type, so it can only be about a request: another
 * would be taken for one of the session's own.
 */
function httpMessage(payload: Uint8Array): Record<string, unknown> {
  const message = decodeControl(payload);
  const { type = HTTP_TYPE } = message;
  if (typeof type !== "string" || !type.startsWith(HTTP_TYPE)) {
    throw new TunnelProtocolError("not about a request");
  }
  const shown = { ...message, _channel: "http" };
  JSON.stringify(message, requireSendable);
  try {
    new ControlFrameDecoder().feed(encodeControlFrame(shown));
  } catch {
    // Nobody could be sent it, and it would be among the events all the same.
    throw new TunnelProtocolError(NOT_IN_A_FRAME);
  }
  return shown;
}

/** Show what came out of a tunnel, or a shell, and keep the last of it. */
export function showOutput(session: Session, data: string, kept = TUNNEL_SCREEN_CHARS): void {
  const ts = wallNow();
  session.publish({ type: "term", data, ts });
  const before = String(session.state.snapshot?.screen ?? "");
  session.state.showing({ type: "snapshot", screen: (before + data).slice(-kept), ts });
}

/** How the agent of a tunnel is sent a frame, or nothing for one that it has no use for. */
export function frameForTunnel(frame: Record<string, unknown>): Uint8Array | undefined {
  const type = String(frame.type);
  if (type.startsWith(HTTP_TYPE)) {
    return encodeFrame(CHANNEL_HTTP, Buffer.from(pyJsonDumps(frame)));
  }
  return type === "input" ? encodeFrame(CHANNEL_DATA, Buffer.from(String(frame.data))) : undefined;
}
