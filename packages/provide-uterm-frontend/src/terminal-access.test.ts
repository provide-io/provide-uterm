//
// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later
//
import { afterEach, expect, it, vi } from "vitest";
import { installTerminalAccess } from "./terminal-access.js";

afterEach(() => { document.body.replaceChildren(); });

it.each([false, true])("leaves raw shell keys alone and exposes a local screen reader toggle, shadow=%s", shadow => {
  const host = document.body.appendChild(document.createElement("div"));
  const root = shadow ? host.attachShadow({ mode: "open" }) : host;
  const container = root.appendChild(document.createElement("div"));
  const input = container.appendChild(document.createElement("textarea"));
  input.className = "xterm-helper-textarea";
  const term = { focus: () => input.focus(), options: { screenReaderMode: false } };
  const cleanup = installTerminalAccess(container, term);
  const raw = vi.fn();
  input.addEventListener("keydown", raw);
  const press = (key: string, modifiers: KeyboardEventInit = {}) =>
    input.dispatchEvent(new KeyboardEvent("keydown", { key, ...modifiers, bubbles: true, cancelable: true }));
  const shortcut = { ctrlKey: true, shiftKey: true };
  const box = container.querySelector<HTMLElement>(".ut-terminal-access")!;
  const button = box.querySelector("button")!;
  term.focus();
  expect(input.getAttribute("aria-keyshortcuts")).toBe("Control+Shift+F6");
  expect(box.hidden).toBe(false);
  expect(press("Tab")).toBe(true);
  expect(box.hidden).toBe(true);
  expect(press("Escape")).toBe(true);
  expect(press("F6", { ...shortcut, isComposing: true })).toBe(true);
  expect(press("F6", { ...shortcut, altKey: true })).toBe(true);
  expect(press("F6", shortcut)).toBe(false);
  expect(raw).toHaveBeenCalledTimes(4);
  expect(button.matches(":focus")).toBe(true);
  expect(input.tabIndex).toBe(-1);
  button.click();
  expect(term.options.screenReaderMode).toBe(true);
  expect(button.getAttribute("aria-pressed")).toBe("true");
  button.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  expect(input.matches(":focus")).toBe(true);
  expect(input.tabIndex).toBe(0);
  press("F6", shortcut);
  button.click();
  expect(term.options.screenReaderMode).toBe(false);
  button.blur();
  expect(input.tabIndex).toBe(0);
  expect(box.hidden).toBe(true);
  cleanup();
  expect(box.isConnected).toBe(false);
  expect(press("F6", shortcut)).toBe(true);
});

it("moves focus to local controls only when native Tab leaves it stranded", async () => {
  const host = document.body.appendChild(document.createElement("div"));
  const root = host.attachShadow({ mode: "open" });
  root.innerHTML = '<div class="hijack-toolbar"><button>Refresh</button></div><div id="term"><textarea class="xterm-helper-textarea"></textarea></div>';
  const container = root.querySelector<HTMLElement>("#term")!;
  const input = root.querySelector("textarea")!;
  const cleanup = installTerminalAccess(container, { focus: () => input.focus(), options: {} });
  const move = () => {
    input.focus();
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "F6", ctrlKey: true, shiftKey: true }));
    const button = container.querySelector("button")!;
    button.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab" }));
  };
  move();
  await new Promise(requestAnimationFrame);
  expect(root.activeElement).toBe(root.querySelector(".hijack-toolbar button"));
  move();
  // A new shortcut before the old Tab frame must retain focus.
  input.focus();
  input.dispatchEvent(new KeyboardEvent("keydown", { key: "F6", ctrlKey: true, shiftKey: true }));
  await new Promise(requestAnimationFrame);
  expect(root.activeElement).toBe(container.querySelector("button"));
  move();
  const other = document.body.appendChild(document.createElement("button"));
  other.focus();
  await new Promise(requestAnimationFrame);
  expect(document.activeElement).toBe(other);
  cleanup();
});
