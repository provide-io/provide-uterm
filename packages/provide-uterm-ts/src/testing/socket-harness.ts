//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

/** A WebSocket without a network, held at the peer's end. */

import {
  type ControlFrameChunk,
  ControlFrameDecoder,
  encodeControlFrame,
  wsFrameToChannelStr,
} from "../control-channel/index.ts";
import type { BrowserRole } from "../hub/index.ts";
import type { SessionHub } from "../server/session-hub.ts";
import { type Dismissal, serveBrowser } from "../server/ws/browser-socket.ts";
import type { SocketConnection, SocketHandler } from "../server/ws/connection.ts";
import { serveWorker } from "../server/ws/worker-socket.ts";
import { anonymousPrincipal, type ServerPrincipal } from "../serverauth/index.ts";

type Frame = Record<string, unknown>;

/** The connection a handler is given, and what the peer does with it. */
export class FakeSocket implements SocketConnection {
  /** Every frame the server sent, and its raw output as `{type: "data"}`. */
  readonly received: Frame[] = [];
  /** Every byte the server sent outside the control channel. */
  readonly bytes: number[] = [];
  /** How the server ended it, if it did. */
  closed: { code: number; reason: string } | undefined;
  /** Whether what is sent to the peer still arrives. */
  broken = false;
  /** While the peer reads nothing: until when. */
  unread: Promise<void> | undefined;
  readonly #said: (string | Uint8Array)[] = [];
  readonly #decoder = new ControlFrameDecoder();
  #over = false;
  readonly #gone = new AbortController();
  #wake: () => void = () => undefined;
  #held: Promise<void> = Promise.resolve();

  /** Let `handler` have the conversation. */
  serve(handler: SocketHandler): this {
    this.#held = handler(this, this.#gone.signal);
    // Looked at when the test ends the conversation.
    this.#held.catch(() => undefined);
    return this;
  }

  async receive(): Promise<string | undefined> {
    const message = await this.receiveMessage();
    return message === undefined ? undefined : wsFrameToChannelStr(message);
  }

  async receiveMessage(): Promise<string | Uint8Array | undefined> {
    while (this.#said.length === 0 && !this.#over) {
      await new Promise<void>((resolve) => {
        this.#wake = resolve;
      });
    }
    return this.#said.shift();
  }

  async sendText(payload: string): Promise<void> {
    if (this.broken || this.#over) {
      throw new Error("connection closed");
    }
    this.received.push(...this.#decoder.feed(payload).map(asFrame));
  }

  async deliver(payload: string): Promise<void> {
    await this.unread;
    return this.sendText(payload);
  }

  async sendBytes(payload: Uint8Array): Promise<void> {
    if (this.broken || this.#over) {
      throw new Error("connection closed");
    }
    this.bytes.push(...payload);
  }

  close(code: number, reason = ""): void {
    this.closed ??= { code, reason };
    this.#over = true;
    this.#wake();
  }

  /** Send raw text or bytes, as a peer does. */
  type(message: string | Uint8Array): Promise<void> {
    this.#said.push(message);
    this.#wake();
    return settled();
  }

  /** Send one control frame, as a peer does. */
  say(frame: Frame): Promise<void> {
    return this.type(encodeControlFrame(frame));
  }

  /** Go away, and wait until the handler is done. */
  async leave(): Promise<void> {
    this.#over = true;
    this.#gone.abort();
    this.#wake();
    await this.#held;
  }

  /** What was received since this was last asked. */
  news(): Frame[] {
    return this.received.splice(0);
  }

  /** The frames of one type received so far. */
  of(type: string): Frame[] {
    return this.received.filter((frame) => frame.type === type);
  }
}

function asFrame(chunk: ControlFrameChunk): Frame {
  return chunk.kind === "data" ? { type: "data", data: chunk.data } : chunk.control;
}

/** Everything that can happen without waiting for a clock or a network has happened. */
export async function settled(): Promise<void> {
  for (let turn = 0; turn < 3; turn += 1) {
    await new Promise((resolve) => setImmediate(resolve));
  }
}

/** Somebody the server knows. */
export function known(subject: string, roles: string[], scope?: string): ServerPrincipal {
  return {
    ...anonymousPrincipal(),
    subject_id: subject,
    roles: new Set(roles),
    ...(scope === undefined ? {} : { admin_session_scope: scope }),
  };
}

/** What the workers' token is wherever the harness connects one. */
export const WORKER_TOKEN = "worker-token"; // pragma: allowlist secret

/** Connect a worker to `hub`, which was made with {@link WORKER_TOKEN}. */
export async function joinWorker(hub: SessionHub, workerId = "w1"): Promise<FakeSocket> {
  const socket = new FakeSocket().serve((connection) =>
    serveWorker(hub, workerId, connection, `Bearer ${WORKER_TOKEN}`),
  );
  await settled();
  return socket;
}

/** How a browser joins. */
export interface Joining {
  workerId?: string;
  role?: BrowserRole;
  principal?: ServerPrincipal;
  dismissed?: () => Dismissal | undefined;
  onlyWatches?: boolean;
  broken?: boolean;
}

/** Where the browsers here connect from. */
export const BROWSER_ADDRESS = "198.51.100.7";

/** Connect a browser to `hub`. */
export async function joinBrowser(hub: SessionHub, joining: Joining = {}): Promise<FakeSocket> {
  const { workerId = "w1", role = "admin", principal = known("alice", [role]) } = joining;
  const socket = new FakeSocket();
  socket.broken = joining.broken ?? false;
  const { dismissed = () => undefined, onlyWatches } = joining;
  socket.serve((connection) =>
    serveBrowser(hub, workerId, connection, principal, role, dismissed, BROWSER_ADDRESS, onlyWatches),
  );
  await settled();
  return socket;
}
