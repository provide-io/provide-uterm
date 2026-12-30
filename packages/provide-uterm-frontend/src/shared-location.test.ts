//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { describe, expect, it, vi } from "vitest";
import { seat } from "./participant.js";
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

function fixture() {
  const pane = document.createElement("section");
  const move = vi.fn();
  const publish = vi.fn();
  const term = Object.assign(document.createElement("div"), {
    moveViewport: move,
    publishViewport: publish,
    viewport: vi.fn(() => ({ top: 10, rows: 20, total: 100 })),
  });
  const location = new SharedLocation(term as unknown as TerminalElement, pane);
  const [share, jump, follow] = pane.querySelectorAll("button");
  const select = pane.querySelector("select")!;
  location.receive({
    type: "presence_sync",
    your_id: "me",
    users: [
      null,
      {},
      { user_id: "missing" },
      { user_id: "a", name: "Lea", scroll_range: [0.2, 0.4] },
      { user_id: "b", name: "Sam", scroll_range: [0.8, 1] },
    ],
  });
  return { pane, move, publish, term, location, select, share: share!, jump: jump!, follow: follow! };
}

describe("participant viewport lifecycle", () => {
  it("sends the latest position once per burst and cancels queued sends on disconnect", () => {
    vi.useFakeTimers();
    try {
      const { term, share, location, publish, pane } = fixture();
      share.click();
      expect(share.getAttribute("aria-pressed")).toBe("true");
      const scroll = () => term.dispatchEvent(new Event("viewport-change"));
      scroll();
      term.viewport.mockReturnValue({ top: 80, rows: 20, total: 100 });
      scroll();
      vi.advanceTimersByTime(100);
      expect(publish.mock.calls).toEqual([[true], [true]]);
      expect(pane.querySelector("span")?.textContent).toBe("Live");
      scroll();
      share.click();
      vi.advanceTimersByTime(100);
      expect(publish.mock.calls).toEqual([[true], [true], [false]]);
      share.click();
      scroll();
      location.reset();
      vi.runAllTimers();
      expect(publish).toHaveBeenCalledTimes(4);
      expect(pane.querySelector(".shared-location")?.hasAttribute("hidden")).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });
  it.each(["wheel", "pointerdown", "touchstart", "keydown"])("stops following after %s", (event) => {
    const { term, location, move, follow, share, publish } = fixture();
    share.click();
    follow.click();
    expect(publish.mock.calls).toEqual([[true], [false]]);
    expect(move).toHaveBeenLastCalledWith(20);
    location.receive({ type: "presence_update", user_id: "a", scroll_range: [0.3, 0.5] });
    expect(move).toHaveBeenLastCalledWith(30);
    term.dispatchEvent(new Event(event));
    location.receive({ type: "presence_update", user_id: "a", scroll_range: [0.45, 0.65] });
    expect(move).toHaveBeenCalledTimes(2);
    expect(follow.getAttribute("aria-pressed")).toBe("false");
  });
  it("keeps a one-time jump independent and removes a withdrawn location", () => {
    const { location, select, move, jump, follow } = fixture();
    follow.click();
    follow.click();
    select.value = "b";
    select.dispatchEvent(new Event("change"));
    jump.click();
    expect(move).toHaveBeenLastCalledWith(80);
    location.receive({ type: "presence_update", user_id: "b", name: "Sam 2" });
    expect(select.selectedOptions[0]?.textContent).toBe(`${seat("b")} · Sam 2 · live`);
    expect(move).toHaveBeenCalledTimes(2);
    location.receive({ type: "presence_update", user_id: "b", scroll_range: [0, 0] });
    expect(select.value).toBe("a");
    location.receive({ type: "presence_update", user_id: "a", scroll_range: null });
    expect(jump.hidden).toBe(true);
    expect(select.options).toHaveLength(0);
  });
});

it("tracks a shared marker and returns to live without sending keys or keeping a stale follow", () => {
  const pane = document.createElement("section");
  pane.innerHTML = '<div class="pane-screen"></div>';
  const term = Object.assign(document.createElement("div"), {
    moveViewport: vi.fn(),
    focusTerminal: vi.fn(),
    viewport: () => ({ top: 79, rows: 20, total: 100 }),
  });
  const location = new SharedLocation(term as unknown as TerminalElement, pane);
  location.receive({
    type: "presence_sync",
    your_id: "me",
    users: [{ user_id: "peer", name: "Jo", color: "#baffed", scroll_range: [0.2, 0.4] }],
  });
  const marker = pane.querySelector<HTMLButtonElement>(".view-track button")!;
  expect(marker.title).toBe("Follow Jo · 20%");
  expect(marker.style.getPropertyValue("--participant")).toBe("#baffed");
  marker.click();
  expect(term.moveViewport).toHaveBeenCalledWith(20);
  expect(pane.querySelector(".shared-location")?.textContent).toContain("Following Jo · 1 line back");
  location.receive({ type: "presence_update", user_id: "peer", scroll_range: [0.4, 0.6] });
  expect(marker.style.top).toBe("50%");
  pane.querySelector(".follow")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  expect(term.moveViewport).toHaveBeenLastCalledWith(80);
  expect(term.focusTerminal).toHaveBeenCalledOnce();
  expect(pane.querySelector(".following")).toBeNull();
  location.receive({ type: "presence_leave", user_id: "peer" });
  expect(pane.querySelector(".view-track button")).toBeNull();
  expect(term.moveViewport).toHaveBeenCalledTimes(3);
});
