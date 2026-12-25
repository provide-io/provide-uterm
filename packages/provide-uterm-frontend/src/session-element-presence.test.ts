//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DeckMux } from "./app/deckmux/deckmux.js";
import { encodeWsFrame } from "./hijack-codec.js";
import { registerUtermSessionElement, type UtermSessionElement } from "./session-element.js";

registerUtermSessionElement();

// The server's third frame on every connection is `presence_sync`, and the
// session page answers it by enabling DeckMux on the element's terminal. The
// element must still be on the socket it opened afterwards.

class FakeSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSED = 3;
  static all: FakeSocket[] = [];
  readyState = FakeSocket.CONNECTING;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  constructor() {
    FakeSocket.all.push(this);
  }
  send() {}
  close() {
    this.readyState = FakeSocket.CLOSED;
    this.onclose?.();
  }
  open() {
    this.readyState = FakeSocket.OPEN;
    this.onopen?.();
  }
}

let element: UtermSessionElement | null = null;

beforeEach(() => {
  FakeSocket.all = [];
  vi.stubGlobal("WebSocket", FakeSocket);
});

afterEach(() => {
  element?.remove();
  element = null;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function connected(onPresenceMessage: (session: UtermSessionElement) => void): Promise<FakeSocket> {
  const session = document.createElement("uterm-session") as UtermSessionElement;
  element = session;
  session.config = { workerId: "presence", onPresenceMessage: () => onPresenceMessage(session) };
  document.body.appendChild(session);
  await session.updateComplete;
  if (FakeSocket.all.length === 0) session.connect();
  const socket = FakeSocket.all.at(-1) as FakeSocket;
  socket.open();
  return socket;
}

describe("presence on <uterm-session>", () => {
  it("keeps its socket when DeckMux is enabled on its terminal", async () => {
    const socket = await connected((session) => {
      new DeckMux(session.terminalElement, null).enable({ autoTransferIdleS: 0, keystrokeQueue: "display" });
    });

    socket.onmessage?.({ data: encodeWsFrame({ type: "presence_sync", users: [] }) });

    expect(socket.readyState).toBe(FakeSocket.OPEN);
    expect(element?.shadowRoot?.querySelector("uterm-presence-bar")).not.toBeNull();
  });

  it("says why, when it does close its socket over a frame", async () => {
    const report = vi.spyOn(console, "error").mockImplementation(() => {});
    const failure = new Error("the page could not take the frame");
    const socket = await connected(() => {
      throw failure;
    });

    socket.onmessage?.({ data: encodeWsFrame({ type: "presence_sync", users: [] }) });

    expect(socket.readyState).toBe(FakeSocket.CLOSED);
    expect(report).toHaveBeenCalledWith(expect.any(String), failure);
  });
});
