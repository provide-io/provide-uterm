//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
/** What the terminal elements make of a socket that the server refuses to open. */

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  NO_ACCESS_TEXT,
  SIGN_IN_ENDED_TEXT,
  UTERM_CLOSE_EVENT,
  type UtermCloseEventDetail,
} from "./connection-events.js";
import { registerUtermSessionElement, type UtermSessionElement } from "./session-element.js";
import { refusalOf } from "./socket-refusal.js";
import { registerTerminalElement, type TerminalElement } from "./terminal-element.js";

registerUtermSessionElement();
registerTerminalElement();

const TERMINAL = "wss://h.example/ws/browser/s1/term";

class FakeSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSED = 3;
  static all: FakeSocket[] = [];
  readyState = FakeSocket.CONNECTING;
  onopen: (() => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;

  constructor(readonly url: string) {
    FakeSocket.all.push(this);
  }
  send(): void {}
  close(): void {
    this.readyState = FakeSocket.CLOSED;
  }
  open(): void {
    this.readyState = FakeSocket.OPEN;
    this.onopen?.();
  }
  ends(code = 1006, reason = ""): void {
    this.readyState = FakeSocket.CLOSED;
    this.onclose?.(new CloseEvent("close", { code, reason }));
  }
}

/** As much of xterm.js as the elements need to be drawn. */
class FakeTerminal {
  options = {};
  buffer = { active: { baseY: 0, cursorY: 0, getLine: () => undefined } };
  open(): void {}
  focus(): void {}
  write(): void {}
  dispose(): void {}
  loadAddon(): void {}
  onData(): void {}
  onResize(): void {}
  attachCustomKeyEventHandler(): void {}
}
class FakeFit {
  fit(): void {}
  proposeDimensions = () => ({ cols: 80, rows: 24 });
}
class FakeObserver {
  observe(): void {}
  disconnect(): void {}
}

const latest = () => FakeSocket.all.at(-1) as FakeSocket;
const asked = vi.fn<typeof fetch>();

/** What the server says over HTTP, from now on. */
function says(status: number | "nothing"): void {
  asked.mockImplementation(async () => {
    if (status === "nothing") throw new TypeError("Failed to fetch");
    return { status } as Response;
  });
}

beforeEach(() => {
  FakeSocket.all = [];
  asked.mockReset();
  vi.stubGlobal("WebSocket", FakeSocket);
  vi.stubGlobal("fetch", asked);
  vi.stubGlobal("sessionStorage", { getItem: () => null, setItem: () => undefined, removeItem: () => undefined });
  vi.stubGlobal("Terminal", FakeTerminal);
  vi.stubGlobal("FitAddon", { FitAddon: FakeFit });
  vi.stubGlobal("ResizeObserver", FakeObserver);
  Object.defineProperty(document, "fonts", {
    value: { ready: Promise.resolve(), addEventListener() {}, removeEventListener() {} },
    configurable: true,
  });
  vi.useFakeTimers();
});

afterEach(() => {
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("why a socket was not opened", () => {
  it("is asked for over HTTP, as the same person, and not from a cache", async () => {
    says(403);
    expect(await refusalOf(TERMINAL)).toBe(403);
    expect(asked).toHaveBeenCalledExactlyOnceWith("https://h.example/api/sessions/s1", {
      cache: "no-store",
      credentials: "include",
      redirect: "manual",
      signal: expect.any(AbortSignal),
    });
    await refusalOf("ws://h.example:81/app/ws/browser/a%2Fb/term");
    expect(asked.mock.lastCall?.[0]).toBe("http://h.example:81/app/api/sessions/a%2Fb");
  });

  it.each([
    [401, 401],
    [403, 403],
    [404, 404],
    [200, null],
    [0, null],
    [429, null],
    [503, null],
    ["nothing", null],
  ] as const)("is known when the answer is about the person: %s", async (status, refusal) => {
    says(status);
    expect(await refusalOf(TERMINAL)).toBe(refusal);
  });

  it.each([`${TERMINAL}?token=x`, "wss://h.example/ws/terminal", "wss://h.example/ws/browser//term", "relative"])(
    "is not asked of %s",
    (url) => {
      expect(refusalOf(url)).toBeNull();
      expect(asked).not.toHaveBeenCalled();
    },
  );
});

type Element = UtermSessionElement | TerminalElement;

function mount(name: string): { el: Element; closes: UtermCloseEventDetail[] } {
  const el = document.createElement(name) as Element;
  el.config = name === "uterm-session" ? { workerId: "s1" } : { wsUrl: "/ws/browser/s1/term" };
  const closes: UtermCloseEventDetail[] = [];
  el.addEventListener(UTERM_CLOSE_EVENT, (event) => closes.push(event.detail));
  document.body.append(el);
  return { el, closes };
}

/** The socket there is ends without having been open, and whatever follows from that is done. */
async function refused(code = 1006): Promise<void> {
  latest().ends(code);
  await vi.advanceTimersByTimeAsync(0);
}

const later = () => vi.advanceTimersByTimeAsync(60_000);

async function shown(el: Element): Promise<string> {
  await el.updateComplete;
  return (el.shadowRoot ?? el).textContent ?? "";
}

describe.each(["uterm-session", "uterm-terminal"])("<%s> that the server does not let in", (name) => {
  it.each([
    [401, SIGN_IN_ENDED_TEXT],
    [403, NO_ACCESS_TEXT],
    [404, NO_ACCESS_TEXT],
  ])("tries once more after %i, and then says why it stops", async (status, text) => {
    says(status);
    const { el, closes } = mount(name);
    el.connect();
    await refused();
    expect(closes).toEqual([{ code: 1006, reason: "", wasClean: false, willReconnect: true, status }]);
    expect(await shown(el)).not.toContain(text);
    await later();
    await refused();
    expect(closes.at(-1)).toMatchObject({ willReconnect: false, status });
    await later();
    expect(FakeSocket.all).toHaveLength(2);
    expect(await shown(el)).toContain(text);
    el.connect();
    latest().open();
    expect(await shown(el)).not.toContain(text);
  });

  it("goes on when it is not the person whom the server refuses", async () => {
    const { el, closes } = mount(name);
    el.connect();
    for (const status of [403, 503, 403, "nothing", 404, 200] as const) {
      says(status);
      await refused();
      await later();
    }
    expect(closes.map((close) => close.status)).toEqual([403, null, 403, null, 404, null]);
    expect(closes.every((close) => close.willReconnect)).toBe(true);
    expect(FakeSocket.all).toHaveLength(7);
    expect(await shown(el)).not.toContain(NO_ACCESS_TEXT);
  });

  it("does not ask after a socket that was open, or whose end says why", async () => {
    says(403);
    const { el, closes } = mount(name);
    el.connect();
    latest().open();
    await refused();
    await later();
    await refused(1008);
    expect(asked).not.toHaveBeenCalled();
    expect(closes.map((close) => close.status)).toEqual([null, null]);
  });

  it("does nothing with the answer when it has been told something else meanwhile", async () => {
    says(403);
    const { el, closes } = mount(name);
    el.connect();
    latest().ends();
    el.disconnect();
    await later();
    expect(FakeSocket.all).toHaveLength(1);
    el.connect();
    latest().ends();
    el.disconnect();
    el.connect();
    latest().ends();
    await vi.advanceTimersByTimeAsync(0);
    expect(closes).toHaveLength(1);
    await later();
    expect(FakeSocket.all).toHaveLength(4);
  });

  it("says that it has no access also when a page stops it at once", async () => {
    says(403);
    const { el } = mount(name);
    el.addEventListener(UTERM_CLOSE_EVENT, (event) => event.preventDefault());
    el.connect();
    await refused();
    await later();
    expect(FakeSocket.all).toHaveLength(1);
    expect(await shown(el)).toContain(NO_ACCESS_TEXT);
  });

  it("says that there is no access when that is what came of a sign-in that ended", async () => {
    says(403);
    const { el, closes } = mount(name);
    el.connect();
    latest().open();
    latest().ends(4401, "your sign-in has ended");
    await later();
    await refused();
    await later();
    await refused();
    expect(closes.map((close) => close.willReconnect)).toEqual([true, true, false]);
    expect(await shown(el)).toContain(NO_ACCESS_TEXT);
  });
});
