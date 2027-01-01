//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
/** Tests for Exclusive-Control HUD, Send-keys escape chips, and input history. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { encodeControlFrame } from "./hijack-codec.js";
import { SEND_KEYS_HELP } from "./send-keys.js";
import { type UtermSessionElement, registerUtermSessionElement } from "./session-element.js";

registerUtermSessionElement();

class MockWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  static instances: MockWebSocket[] = [];

  readyState = MockWebSocket.CONNECTING;
  sent: string[] = [];
  onopen: ((ev: Event) => void) | null = null;
  onclose: ((ev: CloseEvent) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  onmessage: ((ev: MessageEvent) => void) | null = null;

  constructor(public url: string) {
    MockWebSocket.instances.push(this);
  }

  send(data: string): void {
    this.sent.push(data);
  }

  close(): void {
    this.readyState = MockWebSocket.CLOSED;
    this.onclose?.(new CloseEvent("close"));
  }

  open(): void {
    this.readyState = MockWebSocket.OPEN;
    this.onopen?.(new Event("open"));
  }

  receive(data: string): void {
    this.onmessage?.(new MessageEvent("message", { data }));
  }
}

function flushLit(el: HTMLElement): void {
  const session = el as unknown as { isUpdatePending?: boolean; performUpdate?: () => void };
  if (session.isUpdatePending && session.performUpdate) {
    session.performUpdate();
  }
}

function mountConnectedWidget(): { widget: UtermSessionElement; ws: MockWebSocket } {
  const widget = document.createElement("uterm-session") as UtermSessionElement;
  widget.config = { workerId: "ux-worker" };
  document.body.appendChild(widget);
  widget.connect();
  flushLit(widget);

  const ws = MockWebSocket.instances[MockWebSocket.instances.length - 1];
  ws.open();
  ws.receive(
    encodeControlFrame({
      type: "hello",
      worker_online: true,
      can_hijack: true,
      hijacked: true,
      hijacked_by_me: true,
      input_mode: "hijack",
    }),
  );
  flushLit(widget);
  return { widget, ws };
}

describe("UtermSessionElement power-user UX", () => {
  beforeEach(() => {
    MockWebSocket.instances = [];
    vi.stubGlobal("WebSocket", MockWebSocket);
    vi.stubGlobal("sessionStorage", {
      getItem: vi.fn().mockReturnValue(null),
      setItem: vi.fn(),
      removeItem: vi.fn(),
    });
  });

  afterEach(() => {
    document.body.innerHTML = "";
    vi.unstubAllGlobals();
  });

  it("applies .is-controlling and renders Exclusive control pill when hijackedByMe", () => {
    const { widget, ws } = mountConnectedWidget();
    const term = widget.shadowRoot?.querySelector("#terminal");
    const pill = widget.shadowRoot?.querySelector("#leasepill");

    expect(term?.classList.contains("is-controlling")).toBe(true);
    expect(pill?.textContent).toBe("Exclusive control");

    ws.receive(encodeControlFrame({ type: "hijack_state", hijacked: false, owner: null }));
    flushLit(widget);

    expect(widget.shadowRoot?.querySelector("#terminal")?.classList.contains("is-controlling")).toBe(false);
    expect(widget.shadowRoot?.querySelector("#leasepill")).toBeNull();
  });

  it("inserts quick-insert escape chips into #inputfield, keeps focus, and preserves placeholder", async () => {
    const { widget } = mountConnectedWidget();
    widget.shadowRoot?.querySelector<HTMLButtonElement>("#kbdtoggle")?.click();
    await widget.updateComplete;
    const input = widget.shadowRoot?.querySelector("#inputfield") as HTMLInputElement;
    expect(input.placeholder).toBe("Send text · add \\r for Return");
    expect(input.title).toContain(SEND_KEYS_HELP);

    const chips = Array.from(widget.shadowRoot?.querySelectorAll(".hijack-chip") ?? []) as HTMLButtonElement[];
    expect(chips.map((c) => c.dataset.seq)).toEqual(["\\r", "\\e", "\\x03", "\\t"]);

    input.value = "ls";
    input.setSelectionRange(2, 2);
    chips[0].click();
    expect(input.value).toBe("ls\\r");
    expect(widget.shadowRoot?.activeElement).toBe(input);

    chips[2].click();
    expect(input.value).toBe("ls\\r\\x03");
    expect(widget.shadowRoot?.activeElement).toBe(input);
  });

  it("clears recalls and the current draft when control ends", () => {
    const { widget, ws } = mountConnectedWidget();
    const input = widget.shadowRoot?.querySelector("#inputfield") as HTMLInputElement;
    const key = (key: string) => input.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    input.value = "ls";
    key("Enter");
    for (const value of [" private", "a".repeat(4097)]) {
      input.value = value;
      key("Enter");
    }
    key("ArrowUp");
    expect(input.value).toBe("ls");
    ws.receive(encodeControlFrame({ type: "hijack_state", hijacked: false, owner: null }));
    flushLit(widget);
    expect(input.value).toBe("");
    key("ArrowUp");
    expect(input.value).toBe("");
  });

  it("navigates command history with ArrowUp/ArrowDown and caps at 50 entries", () => {
    const { widget } = mountConnectedWidget();
    const input = widget.shadowRoot?.querySelector("#inputfield") as HTMLInputElement;

    const send = (cmd: string) => {
      input.value = cmd;
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    };

    for (let i = 1; i <= 55; i++) {
      send(`cmd-${i}`);
    }

    input.value = "draft-in-progress";

    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    expect(input.value).toBe("cmd-55");

    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    expect(input.value).toBe("cmd-54");

    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    expect(input.value).toBe("cmd-55");

    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    expect(input.value).toBe("draft-in-progress");

    // Walk all the way back: only last 50 commands (cmd-6 .. cmd-55) should exist.
    for (let i = 0; i < 60; i++) {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    }
    expect(input.value).toBe("cmd-6");
  });
});
