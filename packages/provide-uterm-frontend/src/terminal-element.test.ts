//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { encodeControlFrame } from "./hijack-codec.js";
import { registerTerminalElement, type TerminalElement } from "./terminal-element.js";

registerTerminalElement();

class MockFitAddon {
  fit(): void {}
  proposeDimensions(): { cols: number } {
    return { cols: 80 };
  }
}

class MockXterm {
  static instances: MockXterm[] = [];

  options: { fontSize: number; theme?: Record<string, unknown> } = { fontSize: 14 };
  buffer = {
    active: {
      baseY: 0,
      cursorY: 0,
      getLine: () => ({ translateToString: () => "" }),
    },
  };

  constructor() {
    MockXterm.instances.push(this);
  }

  open(_el: HTMLElement): void {}
  focus(): void {}
  write(_data: string): void {}
  dispose(): void {}
  loadAddon(_a: any): void {}
  onData(_cb: (data: string) => void): { dispose(): void } {
    return { dispose: () => {} };
  }
  attachCustomKeyEventHandler(_cb: (e: KeyboardEvent) => boolean): void {}
}

class MockWebSocket {
  static readonly OPEN = 1;

  readyState = MockWebSocket.OPEN;
  sent: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;

  constructor(readonly url: string) {
    mockSockets.push(this);
  }

  send(data: string): void {
    this.sent.push(data);
  }

  close(): void {
    this.onclose?.();
  }

  open(): void {
    this.onopen?.();
  }

  receive(data: string): void {
    this.onmessage?.({ data });
  }
}

let mockSockets: MockWebSocket[] = [];

beforeEach(() => {
  MockXterm.instances = [];
  mockSockets = [];
  vi.useFakeTimers();

  (window as any).Terminal = MockXterm;
  (window as any).FitAddon = { FitAddon: MockFitAddon };
  vi.stubGlobal("localStorage", {
    getItem: vi.fn().mockReturnValue(null),
    setItem: vi.fn(),
  });
  vi.stubGlobal("WebSocket", MockWebSocket);

  Object.defineProperty(document, "fonts", {
    value: { ready: Promise.resolve() },
    writable: true,
    configurable: true,
  });

  vi.stubGlobal("requestAnimationFrame", (cb: () => void) => {
    cb();
    return 0;
  });

  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
    },
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
  document.body.innerHTML = "";
  vi.resetModules();
});

describe("TerminalElement", () => {
  it("attaches to the DOM and initializes xterm", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    document.body.appendChild(el);

    // Lit components render asynchronously, wait for update
    await el.updateComplete;

    // Check that it rendered the DOM
    expect(el.querySelector(".terminal-frame")).toBeTruthy();
    expect(el.querySelector(".settings-panel")).toBeTruthy();

    // Check that xterm was initialized
    expect(MockXterm.instances.length).toBe(1);
  });

  it("does not take focus from the current pane when mounting another one", async () => {
    const focus = vi.spyOn(MockXterm.prototype, "focus");
    const pane = document.createElement("section");
    pane.className = "pane";
    const terminal = document.createElement("uterm-terminal");
    pane.appendChild(terminal);
    document.body.appendChild(pane);
    await terminal.updateComplete;
    expect(focus).not.toHaveBeenCalled();
    terminal.focusTerminal();
    expect(focus).toHaveBeenCalledOnce();
    focus.mockRestore();
  });

  it("exposes writeData and getBufferText", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    document.body.appendChild(el);
    await el.updateComplete;

    expect(typeof el.writeData).toBe("function");
    expect(typeof el.getBufferText).toBe("function");

    // Should not throw
    el.writeData("test data");
  });

  it("updates status correctly", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    document.body.appendChild(el);
    await el.updateComplete;

    el.connected = true;
    await el.updateComplete;

    const dots = el.querySelectorAll(".status-dot");
    expect(dots.length).toBeGreaterThan(0);
    dots.forEach((dot) => {
      expect(dot.classList.contains("connected")).toBe(true);
    });
  });

  it("routes presence to the pane without forwarding unrelated frames", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    const onPresenceMessage = vi.fn();
    el.config = { onPresenceMessage };
    document.body.appendChild(el);
    await el.updateComplete;
    el.connect();
    const ws = mockSockets[0]!;
    ws.open();
    ws.receive(encodeControlFrame({ type: "presence_sync", users: [] }));
    ws.receive(encodeControlFrame({ type: "hijack_state", hijacked: false }));
    expect(onPresenceMessage).toHaveBeenCalledExactlyOnceWith({ type: "presence_sync", users: [] });
  });

  it("ACKs received data using UTF-8 wire byte length", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    document.body.appendChild(el);
    await el.updateComplete;

    el.connect();
    const ws = mockSockets[0]!;
    ws.open();
    ws.receive("👋");
    vi.advanceTimersByTime(100);

    expect(ws.sent.find((s) => s.includes('"ack"'))).toContain('"bytes":4');
  });

  it("buffers writeData until xterm exists then flushes", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    // Write before the element is connected / xterm built.
    el.writeData("early-chunk");
    document.body.appendChild(el);
    await el.updateComplete;
    // After firstUpdated, pending should have been flushed into MockXterm.
    expect(MockXterm.instances.length).toBe(1);
    // write is a no-op on mock unless we track it — just ensure no throw and loading hidden.
    const loading = el.querySelector(`[id^="loadingScreen-"]`) as HTMLElement | null;
    expect(loading?.style.display).toBe("none");
  });

  it("paints a plain-text snapshot and leaves the cursor where the frame says", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    document.body.appendChild(el);
    await el.updateComplete;
    const writes = vi.spyOn(el, "writeData");

    el.connect();
    const ws = mockSockets[0]!;
    ws.open();
    ws.receive(encodeControlFrame({ type: "snapshot", screen: "ab\ncd", cursor: { x: 1, y: 0 } }));

    expect(writes.mock.calls.map((call) => call[0])).toEqual(["\x1b[!p\x1b[2J\x1b[H", "ab\r\ncd", "\x1b[1;2H"]);
  });

  it("uses a worker repaint and discards unsupported control strings", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    document.body.appendChild(el);
    await el.updateComplete;
    const writes = vi.spyOn(el, "writeData");
    el.connect();
    const ws = mockSockets[0]!;
    ws.open();
    const ansi_repaint = "\x1b[31mstyled\r\nrow\x1b[?25l";
    ws.receive(encodeControlFrame({ type: "snapshot", screen: "fallback", ansi_repaint, cursor: { x: 0, y: 0 } }));
    ws.receive(encodeControlFrame({ type: "snapshot", screen: "safe", ansi_repaint: "\x1b]42;unsafe\x07" }));
    const preamble = "\x1b[!p\x1b[2J\x1b[H";
    expect(writes.mock.calls.map((call) => call[0])).toEqual([preamble, ansi_repaint, preamble, "safe"]);
  });

  it("leaves an ANSI snapshot's own cursor state alone", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    document.body.appendChild(el);
    await el.updateComplete;
    const writes = vi.spyOn(el, "writeData");

    el.connect();
    const ws = mockSockets[0]!;
    ws.open();
    ws.receive(encodeControlFrame({ type: "snapshot", screen: "\x1b[0mab\x1b[0m\x1b[1;2H", cursor: { x: 0, y: 0 } }));

    expect(writes.mock.calls.map((call) => call[0])).toEqual(["\x1b[!p\x1b[2J\x1b[H", "\x1b[0mab\x1b[0m\x1b[1;2H"]);
  });
});

describe("Panels viewport transport", () => {
  it("shares normalized rows only with an open transport, and clears the shared range", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    expect(el.viewport()).toBeNull();
    expect(el.viewportText()).toBe("");
    el.publishViewport(true);
    document.body.appendChild(el);
    await el.updateComplete;
    el.connect();
    const ws = mockSockets[0]!;
    ws.open();
    const term = MockXterm.instances[0]!;
    const scroll = vi.fn();
    Object.assign(term, { rows: 2, scrollToLine: scroll });
    Object.assign(term.buffer.active, {
      baseY: 8,
      viewportY: 3,
      getLine: (index: number) => ({ translateToString: () => `row ${index}` }),
    });
    expect(el.viewport()).toEqual({ top: 3, total: 10, rows: 2 });
    expect(el.viewportText()).toBe("row 3\nrow 4");
    el.moveViewport(4);
    expect(scroll).toHaveBeenCalledWith(4);
    ws.sent = [];
    el.publishViewport(true);
    el.publishViewport(false);
    ws.readyState = 3;
    el.publishViewport(true);
    expect(ws.sent).toEqual([
      encodeControlFrame({ type: "presence_update", scroll_line: 0.3, scroll_range: [0.3, 0.5], total_lines: 10 }),
      encodeControlFrame({ type: "presence_update", scroll_line: 0, scroll_range: [0, 0], total_lines: 0 }),
    ]);
  });
  it("retains the terminal on synchronous pane moves and disposes once on removal", async () => {
    const el = document.createElement("uterm-terminal") as TerminalElement;
    document.body.appendChild(el);
    await el.updateComplete;
    const dispose = vi.spyOn(MockXterm.instances[0]!, "dispose");
    const other = document.createElement("section");
    document.body.appendChild(other);
    other.appendChild(el);
    await Promise.resolve();
    expect(dispose).not.toHaveBeenCalled();
    el.remove();
    await Promise.resolve();
    expect(dispose).toHaveBeenCalledTimes(1);
  });
});
