//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { describe, it, expect, vi } from "vitest";
import { destination, readRange, SharedLocation } from "./shared-location.js";
import type { TerminalElement } from "./terminal-element.js";

describe("shared scrollback", () => {
  it("maps a shared position to local history and follows the live edge", () => {
    expect(destination([0.25, 0.5], 25, 200)).toBe(50);
    expect(destination([0.5, 1], 10, 200)).toBe(190);
    expect(destination([0.8, 0.95], 40, 100)).toBe(60);
    for (const invalid of [null, [], [0, 0], [2, 1], [-1, 0.5], [0, Infinity], [0, NaN], ["0", 1], [0, 1, 2]])
      expect(readRange(invalid)).toBeNull();
  });
  it("ignores self, keeps the original peer across sync, and releases on leave", () => {
    const pane = document.createElement("section");
    const move = vi.fn(),
      publish = vi.fn();
    const term = Object.assign(document.createElement("div"), {
      moveViewport: move,
      publishViewport: publish,
      viewport: () => ({ top: 0, rows: 20, total: 100 }),
    });
    const view = new SharedLocation(term as unknown as TerminalElement, pane);
    const user = (id: string) => ({ user_id: id, name: id, scroll_range: [0.1, 0.3] });
    view.receive({ type: "presence_sync", your_id: "me", users: ["me", "a", "b"].map(user) });
    expect(pane.querySelectorAll("option")).toHaveLength(2);
    const follow = pane.querySelectorAll("button")[2];
    follow?.click();
    expect(move).toHaveBeenCalledWith(10);
    view.receive({ type: "presence_sync", users: ["b", "me", "a"].map(user) });
    expect(pane.querySelector("select")?.value).toBe("a");
    view.receive({ type: "presence_leave", user_id: "a" });
    expect(follow?.textContent).toBe("Follow");
    view.receive({ type: "presence_update", user_id: "b", scroll_range: [0.45, 0.65] });
    expect(move).toHaveBeenCalledTimes(2);
    expect(publish).not.toHaveBeenCalled();
    view.reset();
    expect(pane.querySelector("div")?.hidden).toBe(true);
  });
});
