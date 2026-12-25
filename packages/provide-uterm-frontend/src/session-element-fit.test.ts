//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { registerUtermSessionElement, type UtermSessionElement } from "./session-element.js";

registerUtermSessionElement();

// xterm measures a character cell when it opens and when a font option changes,
// not when a webfont arrives. A terminal opened before its font has loaded is
// fitted with the fallback font's cells and then drawn with taller ones, so its
// last rows fall outside the box.

const BOX_HEIGHT = 480;
const FALLBACK_CELL = 15;
const WEBFONT_CELL = 17;

let loadedCell = FALLBACK_CELL;
let element: UtermSessionElement | null = null;

class MeasuringTerminal {
  cols = 80;
  rows = 24;
  cell = loadedCell;
  options: { fontFamily: string };
  constructor(opts: { fontFamily: string }) {
    let family = opts.fontFamily;
    const measure = () => {
      this.cell = loadedCell;
    };
    this.options = {
      get fontFamily() {
        return family;
      },
      set fontFamily(next: string) {
        if (next === family) return;
        family = next;
        measure();
      },
    };
  }
  open() {}
  focus() {}
  dispose() {}
  write() {}
  loadAddon(addon: { term?: MeasuringTerminal }) {
    addon.term = this;
  }
  onData() {
    return { dispose() {} };
  }
  onScroll() {
    return { dispose() {} };
  }
}

class FitAddon {
  term?: MeasuringTerminal;
  fit() {
    if (this.term) this.term.rows = Math.floor(BOX_HEIGHT / this.term.cell);
  }
}

beforeEach(() => {
  loadedCell = FALLBACK_CELL;
  vi.stubGlobal("Terminal", MeasuringTerminal);
  vi.stubGlobal("FitAddon", { FitAddon });
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    callback(0);
    return 1;
  });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
    },
  );
  Object.defineProperty(document, "fonts", { value: new EventTarget(), configurable: true });
});

afterEach(() => {
  element?.remove();
  element = null;
  Reflect.deleteProperty(document, "fonts");
  vi.unstubAllGlobals();
});

async function opened(onResize: (cols: number, rows: number) => void): Promise<MeasuringTerminal> {
  const session = document.createElement("uterm-session") as UtermSessionElement;
  element = session;
  session.config = { workerId: "fit", onResize };
  document.body.appendChild(session);
  await session.updateComplete;
  (session as unknown as { _handleMessage: (message: unknown) => void })._handleMessage({ type: "snapshot", screen: "" });
  return session.terminal as unknown as MeasuringTerminal;
}

describe("fitting <uterm-session>'s terminal", () => {
  it("measures and fits again once a webfont has loaded", async () => {
    const onResize = vi.fn();
    const term = await opened(onResize);
    const family = term.options.fontFamily;
    expect(term.rows).toBe(Math.floor(BOX_HEIGHT / FALLBACK_CELL));

    loadedCell = WEBFONT_CELL;
    document.fonts.dispatchEvent(new Event("loadingdone"));

    expect(term.rows).toBe(Math.floor(BOX_HEIGHT / WEBFONT_CELL));
    expect(onResize).toHaveBeenLastCalledWith(80, term.rows);
    expect(term.options.fontFamily).toBe(family);
  });

  it("leaves a removed element's terminal alone", async () => {
    const onResize = vi.fn();
    await opened(onResize);
    element?.remove();
    onResize.mockClear();

    document.fonts.dispatchEvent(new Event("loadingdone"));

    expect(onResize).not.toHaveBeenCalled();
  });
});
