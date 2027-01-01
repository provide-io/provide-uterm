//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { describe, expect, it, vi } from "vitest";
import { TerminalViewport } from "./terminal-viewport.js";

describe("fixed terminal grid", () => {
  it("holds dimensions across small containers and zoom, then restores automatic fitting", () => {
    const refit = vi.fn();
    const view = new TerminalViewport(refit);
    view.setGrid(120, 30);
    const host = document.createElement("div");
    host.innerHTML = '<div class="xterm"><div class="xterm-screen"></div></div>';
    host.style.overflow = "hidden";
    const screen = host.querySelector(".xterm-screen") as HTMLElement;
    Object.defineProperties(screen, { offsetWidth: { value: 840 }, offsetHeight: { value: 560 } });
    const terminal = { options: { fontSize: 14 }, resize: vi.fn() };
    expect(view.apply(host, terminal, 14)).toBe(true);
    expect(terminal.resize).toHaveBeenCalledWith(120, 30);
    expect(host.style.overflow).toBe("auto");
    expect(host.querySelector<HTMLElement>(".xterm")?.style.width).toBe("840px");
    view.zoom = 1.5;
    expect(view.apply(host, terminal, 14)).toBe(true);
    expect(terminal.options.fontSize).toBe(21);
    expect(terminal.resize).toHaveBeenLastCalledWith(120, 30);
    view.panBy(38, 64);
    expect([host.scrollLeft, host.scrollTop]).toEqual([38, 64]);
    view.fitContainer();
    expect(view.apply(host, terminal, 14)).toBe(false);
    expect(refit).toHaveBeenCalledTimes(3);
    expect(terminal.options.fontSize).toBe(14);
    expect(host.style.overflow).toBe("hidden");
    expect(host.querySelector<HTMLElement>(".xterm")?.style.width).toBe("");
    expect([host.scrollLeft, host.scrollTop]).toEqual([0, 0]);
    expect(view.zoom).toBe(1);
  });

  it("rejects invalid or excessive values without changing the last good configuration", () => {
    const refit = vi.fn();
    const view = new TerminalViewport(refit);
    expect(() => { view.zoom = 1; }).toThrow();
    view.setGrid(80, 25);
    for (const value of [0, -1, 1.5, 1025, Infinity, Number.NaN]) {
      expect(() => view.setGrid(value, 25)).toThrow(RangeError);
      expect(() => view.setGrid(80, value)).toThrow(RangeError);
    }
    for (const value of [0.4, 5, Infinity, Number.NaN]) {
      expect(() => { view.zoom = value; }).toThrow(RangeError);
    }
    expect(() => view.panBy(Number.NaN, 0)).toThrow(RangeError);
    expect(() => view.panBy(0, Infinity)).toThrow(RangeError);
    expect(refit).toHaveBeenCalledTimes(1);
    expect(view.zoom).toBe(1);
  });
});
