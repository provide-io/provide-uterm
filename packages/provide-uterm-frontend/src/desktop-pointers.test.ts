//
// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { DesktopPointers } from "./desktop-pointers.js";

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe = vi.fn();
      disconnect = vi.fn();
    },
  );
});
afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});
function setup() {
  const group = new DesktopPointers();
  const link = { publishDesktopPin: vi.fn() };
  const bar = document.createElement("div");
  const screen = document.createElement("div");
  const canvas = document.createElement("canvas");
  screen.append(canvas);
  document.body.append(bar, screen);
  const dispose = group.attach(screen, bar, "logs", "triage");
  const point = bar.querySelector("button") as HTMLButtonElement;
  const follow = bar.querySelector("select") as HTMLSelectElement;
  const sync = () =>
    group.receive(link, {
      type: "presence_sync",
      your_id: "me",
      users: [
        { user_id: "me", name: "Jo" },
        { user_id: "them", name: "Avery" },
      ],
    });
  const update = (pin: unknown) => group.receive(link, { type: "presence_update", user_id: "them", pin });
  return { group, link, bar, screen, canvas, dispose, point, follow, sync, update };
}
const press = (el: HTMLElement, key: string) => el.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
it("only sends deliberate normalized positions, coalesces arrows and cancels pending movement", () => {
  const { point, canvas, sync, link, dispose, screen } = setup();
  expect(point.parentElement?.hidden).toBe(true);
  sync();
  expect(link.publishDesktopPin).not.toHaveBeenCalled();
  point.click();
  expect(canvas.inert).toBe(true);
  press(point, "ArrowRight");
  press(point, "ArrowUp");
  vi.advanceTimersByTime(60);
  expect(link.publishDesktopPin).toHaveBeenLastCalledWith({ desktop: "logs", x: 0.55, y: 0.45 });
  vi.spyOn(canvas, "getBoundingClientRect").mockReturnValue(new DOMRect(10, 20, 100, 200));
  screen.querySelector(".desktop-guide")?.dispatchEvent(new MouseEvent("pointerdown", { clientX: 120, clientY: 10 }));
  vi.advanceTimersByTime(60);
  expect(link.publishDesktopPin).toHaveBeenLastCalledWith({ desktop: "logs", x: 1, y: 0 });
  press(point, "ArrowLeft");
  press(point, "Escape");
  vi.advanceTimersByTime(100);
  expect(link.publishDesktopPin).toHaveBeenLastCalledWith(null);
  expect(link.publishDesktopPin).toHaveBeenCalledTimes(4);
  expect(canvas.inert).toBe(false);
  dispose();
  expect(screen.children.length).toBe(1);
});
it("filters unrelated and invalid pins and requires explicit follow until leave", () => {
  const { group, link, canvas, update, follow, sync, dispose } = setup();
  sync();
  for (const pin of [
    null,
    { line: 4 },
    { desktop: "logs", x: Infinity, y: 0.3 },
    { desktop: "other", x: 0.2, y: 0.3 },
  ]) {
    update(pin);
    expect(follow.hidden).toBe(true);
  }
  update({ desktop: "logs", x: 0.2, y: 0.3 });
  expect(follow.options[1]?.text).toContain("Avery");
  expect(canvas.style.transform).toBe("");
  follow.selectedIndex = 1;
  follow.dispatchEvent(new Event("change"));
  expect(canvas.style.transform).toBe("scale(2)");
  update({ desktop: "logs", x: 0.7, y: 0.4 });
  expect(canvas.style.transformOrigin).toBe("70% 40%");
  group.receive(link, { type: "presence_leave", user_id: "them" });
  expect(canvas.style.transform).toBe("");
  expect(canvas.inert).toBe(false);
  expect(link.publishDesktopPin).not.toHaveBeenCalled();
  dispose();
});
it("stops sharing when the presence connection closes", () => {
  const { point, group, link, canvas, sync, dispose } = setup();
  sync();
  point.click();
  group.disconnect(link);
  expect(canvas.inert).toBe(false);
  expect(point.parentElement?.hidden).toBe(true);
  sync();
  expect(point.getAttribute("aria-pressed")).toBe("false");
  dispose();
});
it("distinguishes namesakes in the keyboard picker and on the desktop", () => {
  const { group, link, screen, follow, sync, dispose } = setup();
  sync();
  for (const user_id of ["first", "second"]) {
    group.receive(link, {
      type: "presence_update", name: "Lee", user_id, color: "#222222",
      pin: { desktop: "logs", x: 0.3, y: 0.3 },
    });
  }
  expect(follow.options[1]?.text).not.toBe(follow.options[2]?.text);
  follow.selectedIndex = 2;
  follow.dispatchEvent(new Event("change"));
  const marker = screen.querySelector<HTMLElement>("[data-testid=desktop-marker]");
  expect(marker?.dataset.name).toBe(follow.options[2]?.text.slice(5));
  expect(marker?.style.getPropertyValue("--participant")).toBe("#222222");
  dispose();
});
